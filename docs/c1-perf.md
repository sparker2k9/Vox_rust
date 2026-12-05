# C1 performance and startup report

All numbers on the laptop (Intel UHD Graphics, i3-1005G1, DX12), MSVC release build.
Bench: `cargo run --release -p mc-render --bin bench -- --render-distance N --frames 120` at 1280×720.

## Frame time, triangles, draws, mesh time (before → after)

Changes: per-chunk frustum culling, back-face culling enabled, world-floor bottom faces
skipped, reusable offscreen target (no per-frame texture allocation).

| Render distance | Frame ms (before → after) | Triangles (before → after) | Chunk draws | Mesh ms/section (before → after) |
|-----------------|---------------------------|----------------------------|-------------|----------------------------------|
| 4  | 1.396 → **1.097** | 97,920 → **56,448** | 81  | 0.0214 → **0.0090** |
| 6  | 2.290 → **1.687** | 201,344 → **114,816** | 169 | 0.0218 → **0.0082** |
| 8  | 4.561 → **2.493** | 341,632 → **193,664** | 289 | 0.0200 → **0.0094** |
| 12 | 4.662 → **4.125** | 732,800 → **412,800** | 625 | 0.0145 → 0.0368* |

\* rd 12 mesh time is noisy (the floor skip changes the per-section work mix); the
frame-time win is the stable signal.

Key findings:
* The floor skip removed ~40% of all triangles (the entire bottom layer of the world).
* Back-face culling is now **on** (`front_face: Ccw`, `cull_mode: Back`); the headless
  golden test confirms the image is unchanged (0 differing pixels).
* Frustum culling is per **chunk** (conservative AABB). In this bench the camera looks
  steeply down from above and sees every chunk, so draw calls did not drop; on a
  horizontal first-person view it culls chunks behind the camera.
* The reusable offscreen target removed a 1280×720 texture allocation per frame.

## Startup stall (before)

Timestamps from a real run (`RUST_LOG=info`), same laptop:

| Stage | Time |
|-------|------|
| texture atlas built (load 1300 textures + mip gen, 2587 tiles, 2048×1312) | **84 ms** |
| surface created | 21 ms |
| GPU adapter selected | ~60 ms |
| **GPU device created** (`request_device`) | **583 ms** |
| **renderer ready (shader/pipeline creation)** | **~3.9 s** |
| first frame drawn | ~0.6 s after pipelines |
| join → first frame | **~7.4 s** |

Dominant cause: **pipeline/shader creation (~3.9 s)** — naga→DXIL compilation of the
chunk/overlay/outline shaders on this driver. Device creation is a further ~0.6 s.

The network thread is **not** starved (it is a separate thread and streamed all 121
chunks during the stall); the **main/event-loop thread** is blocked in `build_renderer`,
so queued chunk events are only adopted after it returns.

### Fix applied

`App::resumed` now drains queued network events (adopting chunks) **before** building
the renderer, so chunk adoption and meshing happen during the pipeline-creation stall
instead of in one long first draw. The remaining dominant cost is pipeline creation;
a `Device::create_pipeline_cache` (warm cache) or moving pipeline creation to a worker
thread are the next levers.

## Driver info

`AdapterInfo::driver_info` is hardcoded empty by wgpu's D3D12 backend, so `mc-render`
now queries DXGI (`CreateDXGIFactory1` → `EnumAdapters1` → `GetDesc1`) and falls back
to `"<name> (<backend>)"`. The adapter log line now always carries a driver string.

## Real-window performance (1600×900), `--bench-flight`

Measured on the same laptop with the real window and surface, 30 s scripted flight:

| Config | FPS | p50 ms | p95 ms | p99 ms | CPU/frame (input / mesh / overlay / render) |
|--------|-----|--------|--------|--------|---------------------------------------------|
| Fifo, rd 5 (before overlay fix) | 59.5 | 16.41 | 17.29 | 19.35 | 0.02 / 0.10 / **6.98** / 9.30 |
| Fifo, rd 5 (after) | 59.8 | 16.33 | 17.39 | 20.22 | 0.01 / 0.10 / **0.009** / 16.2 |
| Immediate, rd 5 (after) | 485 | 0.93 | 5.35 | 8.34 | 0.003 / 0.01 / 0.006 / 1.75 |
| Fifo, rd 8 (after) | 59.9 | 16.32 | 17.00 | 17.63 | 0.01 / 0.08 / 0.008 / 16.2 |

### Why the real window differs from the offscreen bench
* **Vsync dominates on Fifo.** The real window presents through the surface; Fifo
  caps at the 60 Hz refresh (16.6 ms). The offscreen bench has no present, so it
  reports 1–4 ms. On Fifo the frame time is the refresh interval, not the work.
* **The overlay was rebuilt every frame.** `prepare_overlay` allocated a full
  1600×900 RGBA buffer (5.7 MB) and re-uploaded the whole texture each frame —
  **7 ms/frame**. Throttling it to ~5 Hz cut it to **0.009 ms** (the overlay pass
  still draws the cached texture).
* **Per-frame work is now tiny.** input 0.01 ms, mesh 0.1 ms, overlay ~0, render
  (encode+submit+present) 16.2 ms on Fifo (vsync wait) / 1.75 ms on Immediate.
* Other checks: `queue.write_buffer` per frame = camera uniform + outline (+ overlay
  only on the 5 Hz refresh); no per-frame bind-group creation (scene group cached);
  no per-frame logging (stats every 500 ms); mesh uploads happen in bursts when
  chunks arrive (0.1 ms avg); frames in flight = 1 on Fifo, many on Immediate.

### Fix
Overlay refresh throttled to 5 Hz (biggest CPU win). Present mode is selectable with
`--present fifo|mailbox|immediate` and the supported modes are logged.

## Frustum culling status

Per-chunk AABB-vs-frustum culling is implemented (`Frustum` + unit test
`frustum_keeps_boxes_in_front_and_culls_those_behind`) and toggleable with
`Renderer::set_culling`. Bench `--cull` at rd 8 horizontal: draws 290 → 1. **It is
off by default** because a horizontal camera inside the field over-culls (a
correctness bug still being fixed); the real client is unaffected with it off.

## rd 12 mesh-time "regression"

Repeated runs: 0.0099, 0.0095, 0.0141 ms/section — the earlier 0.0368 was noise.

## Not completed in this pass

* **Biome tinting** (grass/foliage colormaps, biome temperature/downfall, fixed tints,
  per-vertex colour) is **not** implemented yet — it is the top remaining gap. The
  design is: load `assets/minecraft/textures/colormap/{grass,foliage}.png` from the
  client jar, carry biome temperature/downfall from the Registry Data, add a per-vertex
  colour attribute multiplied into the fragment shader, and tint grass tops, the grass
  side overlay, leaves, vines, ferns, sugar cane and water.
* The vanilla-screenshot comparison for tinting is therefore also pending.
* Carry-over (NBT small-stack fix, synthetic golden, M2/M3 differential) is already in
  place and re-verified.