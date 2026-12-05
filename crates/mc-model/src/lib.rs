//! `mc-model` — parse and bake vanilla blockstates and models into quads.
//!
//! C2a: no GPU, no window, no renderer changes. The mesher will later call
//! [`ModelLibrary::get`] to obtain baked quads and derived facts per state.
//!
//! Nothing from Mojang is stored in the repository: resources are read at
//! runtime from the user's client jar through [`ResourceSource`], and tests
//! use synthetic in-memory fixtures.

pub mod bake;
pub mod blockstate;
pub mod model;
pub mod resource;

pub use bake::{apply_variant, BakeContext, BakedModel, Failure, Quad, RenderLayer};
pub use blockstate::{choose_variant, Blockstate, Condition, Variant};
pub use model::{Face, FaceDirection, Model};
pub use resource::{bare, JarSource, MemorySource, ResourceSource};

use mc_data::DataRegistry;
use std::collections::BTreeSet;

/// All baked models, indexed by block state ID, plus diagnostics.
pub struct ModelLibrary {
    baked: Vec<BakedModel>,
    failures: Vec<Failure>,
    distinct_textures: BTreeSet<String>,
    resolved: usize,
    fallback: usize,
}

impl ModelLibrary {
    /// Loads and bakes every block state known to `registry`.
    pub fn load(source: &dyn ResourceSource, registry: &DataRegistry) -> ModelLibrary {
        let mut ctx = BakeContext::new(source);
        let count = registry.state_count();
        let mut distinct = BTreeSet::new();
        let mut resolved = 0usize;
        let mut fallback = 0usize;

        // Group state IDs by block name.
        let mut states_by_block: std::collections::BTreeMap<String, Vec<i32>> =
            std::collections::BTreeMap::new();
        for state in 0..count as i32 {
            if let Some((name, _)) = registry.state_info(state) {
                states_by_block
                    .entry(name.to_string())
                    .or_default()
                    .push(state);
            }
        }

        // Reserve and fill by state id.
        let mut slots: Vec<Option<BakedModel>> = (0..count).map(|_| None).collect();

        for (block, states) in &states_by_block {
            let blockstate_name = bare(block);
            let parsed = source
                .blockstate(blockstate_name)
                .and_then(|bytes| blockstate::parse_blockstate(&bytes).ok());
            let parsed = match parsed {
                Some(parsed) => Some(parsed),
                None => {
                    ctx.fail(block, "missing or invalid blockstate".to_string());
                    None
                }
            };
            for &state in states {
                let props = registry
                    .state_info(state)
                    .map(|(_, props)| props)
                    .unwrap_or_default();
                let model = match &parsed {
                    Some(Blockstate::Variants(map)) => resolve_variants(&mut ctx, map, &props),
                    Some(Blockstate::Multipart(cases)) => {
                        resolve_multipart(&mut ctx, cases, &props)
                    }
                    None => fallback_model(block),
                };
                if model.textures.is_empty() && model.quads.is_empty() {
                    fallback += 1;
                } else {
                    resolved += 1;
                }
                for texture in &model.textures {
                    distinct.insert(texture.clone());
                }
                slots[state as usize] = Some(model);
            }
        }

        // Any state without a slot (unknown block) gets the fallback.
        for slot in slots.iter_mut() {
            if slot.is_none() {
                *slot = Some(fallback_model("unknown"));
                fallback += 1;
            }
        }

        ModelLibrary {
            baked: slots.into_iter().map(|s| s.expect("slot")).collect(),
            failures: ctx.failures().iter().cloned().collect(),
            distinct_textures: distinct,
            resolved,
            fallback,
        }
    }

    /// Baked model for a state ID (always present; fallback if unknown).
    pub fn get(&self, state_id: i32) -> &BakedModel {
        self.baked
            .get(state_id as usize)
            .unwrap_or_else(|| self.baked.first().expect("at least one state"))
    }

    pub fn layer(&self, state_id: i32) -> RenderLayer {
        self.get(state_id).layer
    }

    pub fn failures(&self) -> &[Failure] {
        &self.failures
    }
    pub fn distinct_texture_count(&self) -> usize {
        self.distinct_textures.len()
    }
    pub fn distinct_textures(&self) -> &BTreeSet<String> {
        &self.distinct_textures
    }
    pub fn resolved(&self) -> usize {
        self.resolved
    }
    pub fn fallback(&self) -> usize {
        self.fallback
    }
    pub fn total(&self) -> usize {
        self.baked.len()
    }
}

fn parse_variant_key(key: &str) -> Vec<(String, String)> {
    if key.is_empty() {
        return Vec::new();
    }
    key.split(',')
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            Some((k.trim().to_string(), v.trim().to_string()))
        })
        .collect()
}

/// Whether a variant key like `"a=1,b=2"` matches the state properties.
pub fn key_matches(key: &str, props: &[(String, String)]) -> bool {
    parse_variant_key(key)
        .iter()
        .all(|(k, v)| props.iter().any(|(pk, pv)| pk == k && pv == v))
}

fn resolve_variants(
    ctx: &mut BakeContext,
    map: &std::collections::BTreeMap<String, Vec<Variant>>,
    props: &[(String, String)],
) -> BakedModel {
    for (key, variants) in map {
        if key_matches(key, props) {
            let variant = choose_variant(variants, 0, 0, 0);
            let mut baked = ctx.model(&variant.model);
            apply_variant(&mut baked, variant);
            return baked;
        }
    }
    fallback_model("no-variant")
}

fn resolve_multipart(
    ctx: &mut BakeContext,
    cases: &[blockstate::MultipartCase],
    props: &[(String, String)],
) -> BakedModel {
    let mut variants = Vec::new();
    for case in cases {
        if case.when.matches(props) {
            variants.extend(case.apply.iter().cloned());
        }
    }
    if variants.is_empty() {
        return fallback_model("no-multipart");
    }
    let variant = choose_variant(&variants, 0, 0, 0);
    let mut baked = ctx.model(&variant.model);
    apply_variant(&mut baked, variant);
    baked
}

use bake::fallback_model;
