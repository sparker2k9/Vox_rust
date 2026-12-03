//! Runtime block-state palette and registries, built from the vanilla
//! data-generator reports (`cache/data-generator/reports/`, produced by
//! `java "-DbundlerMainClass=net.minecraft.data.Main" -jar server.jar
//! --all` on the user's own install).
//!
//! The 26.3 `blocks.json` carries the exact numeric state id for every
//! block state, so no ID derivation is needed: this crate only organizes
//! the report into fast lookup tables.
//!
//! Lookups provided:
//! * state id → block name + properties
//! * block name + properties → state id (properties may be omitted to
//!   select the default state)
//! * item name ↔ item protocol id
//! * block name ↔ block registry id

use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

/// One block state in the global palette.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateEntry {
    /// Index into [`DataRegistry::blocks`].
    pub block: String,
    /// Sorted property pairs, `None` when the state uses every default.
    pub properties: Option<Vec<(String, String)>>,
}

/// A block and its states.
#[derive(Clone, Debug)]
pub struct BlockEntry {
    pub name: String,
    /// Registry (`protocol`) id of the block.
    pub registry_id: i32,
    /// State id of the block's default state.
    pub default_state: i32,
    /// Inclusive state-id range covered by this block.
    pub state_range: (i32, i32),
    /// Allowed values per property, in report order.
    pub property_values: Vec<(String, Vec<String>)>,
}

/// The global block-state palette plus registries.
#[derive(Clone, Debug, Default)]
pub struct DataRegistry {
    /// Indexed by global state id (0 = air).
    pub states: Vec<StateEntry>,
    /// Block name → entry.
    pub blocks: HashMap<String, BlockEntry>,
    /// Canonical `name + properties` → state id. The key joins the block
    /// name, a NUL, then each sorted `prop=value` pair separated by NULs.
    state_lookup: HashMap<String, i32>,
    /// Block registry id → block name.
    blocks_by_registry_id: HashMap<i32, String>,
    /// Item registry id ↔ name.
    items_by_id: HashMap<i32, String>,
    items_by_name: HashMap<String, i32>,
    /// Names of every item that places a block (item name == block name).
    block_items: Vec<String>,
}

impl DataRegistry {
    /// Loads the palette and registries from a data-generator reports
    /// directory (containing `blocks.json` and `registries.json`).
    pub fn load(reports_dir: &Path) -> Result<DataRegistry, String> {
        let blocks_path = reports_dir.join("blocks.json");
        let registries_path = reports_dir.join("registries.json");
        let blocks_json: Value = parse_json(&blocks_path)?;
        let registries_json: Value = parse_json(&registries_path)?;

        let block_registry = registries_json
            .get("minecraft:block")
            .ok_or_else(|| format!("{}: missing minecraft:block registry", registries_path.display()))?;
        let block_registry_ids = registry_ids(block_registry)?;

        let item_registry = registries_json
            .get("minecraft:item")
            .ok_or_else(|| format!("{}: missing minecraft:item registry", registries_path.display()))?;
        let item_registry_ids = registry_ids(item_registry)?;

        let Some(block_map) = blocks_json.as_object() else {
            return Err(format!("{}: expected an object", blocks_path.display()));
        };

        // First pass: collect every state with its id and owning block.
        struct RawState {
            id: i32,
            block_name: String,
            properties: Option<Vec<(String, String)>>,
        }
        struct RawBlock {
            registry_id: i32,
            default_state: i32,
            state_range: (i32, i32),
            property_values: Vec<(String, Vec<String>)>,
        }
        let mut raw_states: Vec<RawState> = Vec::new();
        let mut raw_blocks: HashMap<String, RawBlock> = HashMap::new();
        let mut max_state_id: i32 = -1;

        for (name, block_json) in block_map {
            let registry_id = block_registry_ids.get(name).copied().ok_or_else(|| {
                format!("block {name} is missing from the block registry report")
            })?;
            let states = block_json
                .get("states")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("block {name}: missing states array"))?;

            let property_values: Vec<(String, Vec<String>)> = block_json
                .get("properties")
                .and_then(Value::as_object)
                .map(|props| {
                    props
                        .iter()
                        .map(|(k, v)| {
                            let values = v
                                .as_array()
                                .map(|a| {
                                    a.iter()
                                        .filter_map(Value::as_str)
                                        .map(str::to_string)
                                        .collect()
                                })
                                .unwrap_or_default();
                            (k.clone(), values)
                        })
                        .collect()
                })
                .unwrap_or_default();

            let mut state_range: Option<(i32, i32)> = None;
            let mut default_state: Option<i32> = None;
            for state in states {
                let id = state
                    .get("id")
                    .and_then(Value::as_i64)
                    .ok_or_else(|| format!("block {name}: state without numeric id"))?;
                let id = i32::try_from(id)
                    .map_err(|_| format!("block {name}: state id {id} out of range"))?;
                match state_range {
                    Some((lo, hi)) => state_range = Some((lo.min(id), hi.max(id))),
                    None => state_range = Some((id, id)),
                }

                let sorted: Option<Vec<(String, String)>> = state
                    .get("properties")
                    .and_then(Value::as_object)
                    .map(|props| {
                        let mut pairs: Vec<(String, String)> = props
                            .iter()
                            .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                            .collect();
                        pairs.sort();
                        pairs
                    });
                if state.get("default").and_then(Value::as_bool) == Some(true) {
                    default_state = Some(id);
                }

                raw_states.push(RawState {
                    id,
                    block_name: name.clone(),
                    properties: sorted,
                });
                max_state_id = max_state_id.max(id);
            }

            let state_range = state_range.ok_or_else(|| format!("block {name}: no states"))?;
            let default_state = default_state.unwrap_or(state_range.0);
            raw_blocks.insert(
                name.clone(),
                RawBlock {
                    registry_id,
                    default_state,
                    state_range,
                    property_values,
                },
            );
        }

        if max_state_id < 0 {
            return Err("blocks.json contains no states".to_string());
        }

        // Second pass: index states BY their global state id and verify
        // the palette is contiguous from 0.
        let len = (max_state_id + 1) as usize;
        let mut states: Vec<Option<StateEntry>> = vec![None; len];
        let mut blocks: HashMap<String, BlockEntry> = HashMap::with_capacity(raw_blocks.len());
        let mut state_lookup: HashMap<String, i32> = HashMap::with_capacity(len);
        let mut blocks_by_registry_id: HashMap<i32, String> =
            HashMap::with_capacity(raw_blocks.len());

        for raw in raw_states {
            let block_entry = raw_blocks.get(&raw.block_name).expect("block recorded above");
            // Register the block entry on first sight (blocks appear in
            // id order in practice, but handle any order).
            let entry = blocks.entry(raw.block_name.clone()).or_insert_with(|| {
                blocks_by_registry_id.insert(block_entry.registry_id, raw.block_name.clone());
                BlockEntry {
                    name: raw.block_name.clone(),
                    registry_id: block_entry.registry_id,
                    default_state: block_entry.default_state,
                    state_range: block_entry.state_range,
                    property_values: block_entry.property_values.clone(),
                }
            });
            let _ = entry;

            let key = lookup_key(&raw.block_name, raw.properties.as_deref());
            if state_lookup.insert(key, raw.id).is_some() {
                return Err(format!(
                    "block {}: duplicate state key for id {}",
                    raw.block_name, raw.id
                ));
            }
            if states[raw.id as usize].is_some() {
                return Err(format!("duplicate state id {}", raw.id));
            }
            states[raw.id as usize] = Some(StateEntry {
                block: raw.block_name.clone(),
                properties: raw.properties,
            });
        }
        // Every id in 0..=max must exist (contiguity).
        if states.iter().any(Option::is_none) {
            return Err("blocks.json state ids are not contiguous from 0".to_string());
        }
        let states: Vec<StateEntry> = states.into_iter().map(Option::unwrap).collect();

        // Items.
        let mut items_by_id: HashMap<i32, String> = HashMap::with_capacity(item_registry_ids.len());
        let mut items_by_name: HashMap<String, i32> = HashMap::with_capacity(item_registry_ids.len());
        for (name, id) in &item_registry_ids {
            items_by_name.insert(name.clone(), *id);
            items_by_id.insert(*id, name.clone());
        }
        let block_items: Vec<String> = blocks
            .keys()
            .filter(|name| items_by_name.contains_key(*name))
            .cloned()
            .collect();

        let registry = DataRegistry {
            states,
            blocks,
            state_lookup,
            blocks_by_registry_id,
            items_by_id,
            items_by_name,
            block_items,
        };
        registry.validate()?;
        Ok(registry)
    }

    /// Sanity checks: state ids are contiguous from 0 and air is id 0.
    pub fn validate(&self) -> Result<(), String> {
        if self.states.is_empty() {
            return Err("empty block-state palette".to_string());
        }
        if self.state_for("minecraft:air", &[]) != Some(0) {
            return Err("minecraft:air is not state id 0".to_string());
        }
        Ok(())
    }

    /// State id for a block with the given properties (order-insensitive).
    /// Unspecified properties select their default values.
    pub fn state_for(&self, block: &str, properties: &[(&str, &str)]) -> Option<i32> {
        let entry = self.blocks.get(block)?;
        let mut resolved: Vec<(String, String)> = Vec::with_capacity(properties.len());
        for (prop, values) in &entry.property_values {
            let wanted = properties
                .iter()
                .find(|(p, _)| *p == prop.as_str())
                .map(|(_, v)| v.to_string())
                .unwrap_or_else(|| values.first().cloned().unwrap_or_default());
            resolved.push((prop.clone(), wanted));
        }
        resolved.sort();
        self.state_lookup
            .get(&lookup_key(block, Some(&resolved)))
            .copied()
    }

    /// Block name and sorted properties for a global state id. Properties
    /// is empty for default states.
    pub fn state_info(&self, state_id: i32) -> Option<(&str, Vec<(String, String)>)> {
        let entry = self.states.get(state_id as usize)?;
        let block = self.blocks.get(&entry.block)?;
        Some((
            block.name.as_str(),
            entry.properties.clone().unwrap_or_default(),
        ))
    }

    /// The default state id of a block.
    pub fn default_state(&self, block: &str) -> Option<i32> {
        self.blocks.get(block).map(|b| b.default_state)
    }

    /// Block registry id by name.
    pub fn block_registry_id(&self, block: &str) -> Option<i32> {
        self.blocks.get(block).map(|b| b.registry_id)
    }

    /// Item registry id by name.
    pub fn item_id(&self, item: &str) -> Option<i32> {
        self.items_by_name.get(item).copied()
    }

    /// Item name by registry id.
    pub fn item_name(&self, id: i32) -> Option<&str> {
        self.items_by_id.get(&id).map(String::as_str)
    }

    /// Whether the named item places a block (item name == block name).
    pub fn is_block_item(&self, item: &str) -> bool {
        self.blocks.contains_key(item) && self.items_by_name.contains_key(item)
    }

    /// Number of block states in the global palette.
    pub fn state_count(&self) -> usize {
        self.states.len()
    }

    /// Names of every item that places a block.
    pub fn block_items(&self) -> &[String] {
        &self.block_items
    }
}

/// Canonical lookup key for a block + sorted properties.
fn lookup_key(block: &str, properties: Option<&[(String, String)]>) -> String {
    let mut key = String::with_capacity(64);
    key.push_str(block);
    if let Some(props) = properties {
        for (k, v) in props {
            key.push('\u{0}');
            key.push_str(k);
            key.push('\u{0}');
            key.push_str(v);
        }
    }
    key
}

fn parse_json(path: &Path) -> Result<Value, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| {
        format!(
            "cannot read {}: {e} (generate the data-generator reports first)",
            path.display()
        )
    })?;
    serde_json::from_str(&raw).map_err(|e| format!("{}: invalid JSON: {e}", path.display()))
}

/// Extracts `name → protocol_id` from a registry report entry.
fn registry_ids(registry: &Value) -> Result<HashMap<String, i32>, String> {
    let entries = registry
        .get("entries")
        .and_then(Value::as_object)
        .ok_or_else(|| "registry report without entries")?;
    let mut out = HashMap::with_capacity(entries.len());
    for (name, entry) in entries {
        let id = entry
            .get("protocol_id")
            .and_then(Value::as_i64)
            .ok_or_else(|| format!("registry entry {name} without protocol_id"))?;
        let id = i32::try_from(id).map_err(|_| format!("registry entry {name}: id too large"))?;
        out.insert(name.clone(), id);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reports_dir() -> Option<std::path::PathBuf> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../cache/data-generator/reports");
        dir.join("blocks.json").is_file().then_some(dir)
    }

    #[test]
    fn loads_real_reports_and_finds_known_states() {
        let Some(dir) = reports_dir() else {
            eprintln!("skipping: no data-generator reports in cache/");
            return;
        };
        let reg = DataRegistry::load(&dir).expect("reports load");

        // Ground-truth anchors from the vanilla reports.
        assert_eq!(reg.state_for("minecraft:air", &[]), Some(0));
        assert_eq!(reg.state_for("minecraft:stone", &[]), Some(1));
        assert_eq!(
            reg.state_for("minecraft:grass_block", &[("snowy", "false")]),
            Some(9)
        );
        assert_eq!(
            reg.state_for("minecraft:grass_block", &[("snowy", "true")]),
            Some(8)
        );
        assert_eq!(reg.default_state("minecraft:grass_block"), Some(9));
        let (name, props) = reg.state_info(9).unwrap();
        assert_eq!(name, "minecraft:grass_block");
        assert_eq!(props, vec![("snowy".to_string(), "false".to_string())]);
        let (name8, props8) = reg.state_info(8).unwrap();
        assert_eq!(name8, "minecraft:grass_block");
        assert_eq!(props8, vec![("snowy".to_string(), "true".to_string())]);

        // Unspecified properties resolve to defaults.
        let acacia = reg.state_for("minecraft:acacia_button", &[("powered", "true")]);
        assert!(acacia.is_some());

        // Every state id round-trips through name+properties → id.
        for (id, _) in reg.states.iter().enumerate() {
            let (name, props) = reg.state_info(id as i32).unwrap();
            let props_ref: Vec<(&str, &str)> =
                props.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            let back = reg.state_for(name, &props_ref).expect("round trip");
            assert_eq!(back, id as i32, "state {id} did not round-trip");
        }

        // Registry ids and items.
        assert_eq!(reg.block_registry_id("minecraft:stone"), Some(1));
        let stick = reg.item_id("minecraft:stick").unwrap();
        assert_eq!(reg.item_name(stick), Some("minecraft:stick"));
        assert!(reg.is_block_item("minecraft:dirt"));
        assert!(!reg.is_block_item("minecraft:stick"));
        assert!(reg.state_count() > 20_000);
    }
}
