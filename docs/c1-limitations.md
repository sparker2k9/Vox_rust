# C1 limitations and the "zero `view_proj`" root cause

This document records two things: the properly root-caused bind-group /
`view_proj` bug, and the known gaps that remain at the end of Client
Milestone C1.

## 1. The bind-group / zero-`view_proj` bug

### The symptom

An early revision of the renderer produced a blank (sky-only) frame. The
uniform that carries the camera matrix (`CameraUniform.view_proj`) appeared to
be all zeros, so every vertex was transformed to the origin and nothing
rasterised. The fix that landed in commit `ecd8aae` created the scene bind
group *lazily* (on first render, after `set_camera`) instead of eagerly (in
`Renderer::new`, before `set_camera`), with the comment:

> some drivers (notably the WARP software adapter) hand back a zeroed buffer
> view for a bind group created before the uniform buffer has been written.

### Why that explanation is wrong

A wgpu `BindGroup` does **not** snapshot the contents of a buffer. It stores a
*handle* to the `Buffer` object (a GPU virtual-address range plus size). The
shader reads the buffer's contents at draw time, through that handle.

`Queue::write_buffer` copies bytes into that same `Buffer` allocation, and wgpu
guarantees that queue operations execute in submission order. So the sequence

```
create bind group  ->  write_buffer(camera)  ->  submit(render pass)
```

and the sequence

```
write_buffer(camera)  ->  create bind group  ->  submit(render pass)
```

leave the buffer with identical bytes at the moment the draw executes. The bind
group points at the same allocation in both cases. **Creating the bind group
before or after the camera write cannot change what the shader reads.** The
"eager bind group zeroed the uniform on WARP" story is a misdiagnosis: the
ordering change was a no-op that happened to ship alongside the real fixes.

### What actually produced the blank frame

Two real, separately-committed bugs were responsible:

1. **The camera was at the player's feet, not the eyes** (fixed in `7575b08`).
   Looking horizontally from ground level puts the terrain exactly edge-on, so
   the frame is almost entirely sky — it looks "blank" even though the uniform
   is correct.
2. **The headless readback path** read the texture back on the first frame,
   before the first present had settled. That is a readback-timing issue, not a
   uniform issue.

The frame-statistics logging added in `532c277` is what made the real cause
visible (draw-call counts and the camera position), after which the camera fix
resolved it.

### The proof

`crates/mc-render/tests/bind_group_order.rs` renders the same scene twice on
the real adapter:

* **Eager** — `Renderer::prime_scene_bind_group()` is called *before*
  `set_camera`, reproducing the original ordering exactly.
* **Lazy** — the bind group is created on first render, after `set_camera`.

The test asserts that the eager path draws geometry (not a blank frame) and
that the eager and lazy images agree within a small per-pixel tolerance. If the
original ordering really zeroed the uniform, the eager path would be blank and
the test would fail. It passes, which proves the ordering is not the cause.

A second test, `crates/mc-render/tests/windowed_render.rs`, drives the real
window/surface path (`Renderer::render`, the same entry point the game client
uses) and asserts a chunk draw is issued — covering the path the bug was first
observed on.

### What we keep, and why

`Renderer` still creates the scene bind group lazily. This is now documented in
the code as a **non-semantic** choice (see `Renderer::scene_bind_group`): it is
kept only so the group is built after the first camera write, which is the
natural order. It is not a correctness fix. If a future driver genuinely needed
the uniform written before first use, the correct lever is "write the uniform
before the first submit" — which `set_camera` already does — not bind-group
creation order.

## 2. Known gaps at the end of C1

* **No frustum or occlusion culling.** Every loaded chunk in range is drawn
  every frame. Chunk count grows with `(2r+1)^2`.
* **No greedy meshing / AO.** The mesher emits one quad per visible face; there
  is no ambient occlusion baked into the vertex light beyond the directional
  face shade.
* **Transparent pass is not sorted.** Water/glass quads are drawn in mesh order;
  there is no back-to-front sort, so overlapping transparency can be wrong.
* **Software adapter is a fallback, not a target.** On a machine with only
  WARP/llvmpipe the client runs but is very slow; the adapter layer warns
  loudly. C1 does not attempt to make software rendering fast.
* **Downlevel limits are requested unconditionally.** This maximises the chance
  of getting a device on old/software drivers; it forgoes higher limits that a
  discrete GPU could offer. It costs nothing for C1's tiny buffers and atlas.
* **The golden image is generated on first run.** The tolerance-based golden
  test writes `crates/mc-render/tests/golden/headless_scene.png` if it is
  missing (or `UPDATE_GOLDEN=1` is set) and compares against it thereafter. The
  first run on a new machine therefore *creates* the baseline; commit it after
  reviewing it. This is deliberate: an exact checksum is too brittle across
  Intel / WARP / llvmpipe, while a per-pixel tolerance is stable.
* **Frame-time numbers depend on the adapter.** The report's frame times are
  measured with `cargo run -p mc-render --bin bench`; on a software adapter they
  are not representative.