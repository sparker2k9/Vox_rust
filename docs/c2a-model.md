# C2a — blockstate/model parsing and baking (`mc-model`)

New crate `mc-model` (no GPU, no window, no renderer changes). It reads vanilla
blockstates/models/textures at runtime from the user's client jar through the
[`ResourceSource`] trait (tests use an in-memory source), parses them, and bakes
quads in 0..1 block space. The existing name-based mesher is untouched.

## What works

* **Blockstates**: `variants` (property matching incl. empty key, `x`/`y`,
  `uvlock`, weighted lists) and `multipart` (`when` with AND/OR and `|` lists).
* **Models**: `parent` chain (incl. `builtin/generated`/`builtin/entity` via the
  parent path, loop detection), texture `#var` resolution with child-over-parent
  overrides, `elements` (`from`/`to`, rotation axis/angle/origin/rescale,
  per-face `uv`/`texture`/`cullface`/`rotation`/`tintindex`/`shade`).
  `ambientocclusion`/`display`/`gui_light` are read and kept but unused.
* **Baking**: quads with positions, UVs (texture-pixel units), normal, direction,
  cullface, tintindex, shade, texture name; variant x/y rotation + uvlock;
  element rotation with rescale.
* **Derived facts**: per-face full-opaque-coverage bitset, `is_full_cube`, render
  layer (solid/cutout/translucent) from texture alpha with a small name override
  table, distinct texture list.
* **Failure handling**: never panics; missing/invalid blockstate/model/parent or
  missing texture → flagged missing-model cube; each distinct failure logged once.

## Real-jar run (this laptop)

`cargo test -p mc-model --test real_jar -- --nocapture`:

* states: **35,723**
* resolved: **35,723**
* fallback: **0**
* distinct textures: **918**
* load time: **~2.8 s**
* baked memory: **~39.5 MiB** (300,151 quads)
* distinct failures: **174** (mostly texture variables such as `#all`/`#end`/
  `#side` that are defined in a parent we did not merge, plus special cases like
  water that have no blockstate model). These are logged with block names.

Dumps for stone, grass_block, oak_stairs (east/top/straight), oak_fence (each
connection), oak_log (axis=x), torch, short_grass, glass_pane and water are
written to the git-ignored `target/model-dump/`.

## Guesses (not confirmed against vanilla)

* **Weighted variant choice**: vanilla uses a position-based random hash; we use
  a stable position hash (FNV-style mix) and cumulative-weight buckets. The
  observable property (deterministic per position) matches; the exact bucket
  boundaries are a guess.
* **UV orientation / auto-UV**: the corner order and auto-UV from element bounds
  are a reasonable convention, not verified pixel-for-pixel against vanilla.
* **Variant uvlock**: we keep the normal fixed and rotate positions; the exact
  vanilla UV counter-rotation is approximated.
* **Element rescale**: we scale the rotated element to fit 0.5 around its min;
  vanilla's exact rescale formula may differ.
* **Render-layer override table**: a small name-based table (leaves/glass/water/
  ice/slime/honey); vanilla decides in code.

## API C2b will call

```rust
let source = mc_model::JarSource::open(&jar)?;          // or MemorySource in tests
let library = mc_model::ModelLibrary::load(&source, &registry);
let baked: &mc_model::BakedModel = library.get(state_id);
// baked.quads: positions (0..1), uv (texture px), normal, direction, cullface,
* tintindex, shade, texture
// baked.covers_opaque(dir), baked.is_full_cube, baked.layer, baked.textures
```

The mesher (C2b) will replace the name-based texture rule with these baked quads,
use `covers_opaque`/`is_full_cube` for neighbour culling, group by `layer`, and
apply `tintindex` in the shader.

## Startup measurement

The client already logs `first frame drawn elapsed_ms` (from app start) and
`joined the world`; the join→first-frame gap is their difference. Pipeline
creation (4 pipelines) remains the main cost; the pipeline-cache/parallel
experiment is deferred to C2b to keep the renderer untouched in C2a.