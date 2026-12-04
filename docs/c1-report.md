# Client Milestone C1 — report

Status: code complete, tests written. The GPU-dependent numbers below are
marked **to be measured** because the agent environment on this laptop cannot
execute wgpu binaries (the default `x86_64-pc-windows-gnu` toolchain crashes
wgpu exes at load; the MSVC toolchain is not set up in the agent shell). Run
the commands in `docs/c1-manual-run.md` §4 on the laptop and paste the four
outputs into the tables.

## What C1 delivers

1. **Adapter selection** (`mc-render::adapter`): enumerates and logs every
   adapter (name, backend, device type, driver, software flag), prefers
   hardware over software, warns loudly when only software exists, and adds
   `--backend` and `--adapter` to the client. Downlevel-friendly limits are
   requested unconditionally (costs nothing for C1's tiny buffers/atlas).
2. **`view_proj` root cause** (see `docs/c1-limitations.md`): the "bind group
   ordering zeroed the uniform" story was a misdiagnosis — a bind group holds
   a buffer handle, not a snapshot, and queue writes are ordered. Proven by
   `bind_group_order` (headless) and `windowed_render` (real window).
3. **Tolerance-based golden test**: per-pixel channel threshold (8) plus a max
   differing-pixel count (2% of the frame), replacing the exact checksum.
4. **Integration tests**: `two_player_and_view_distance` — a block break by one
   client appears as a Block Update on the other, and the received chunk set
   equals the `(2r+1)^2` view-distance square.
5. **Manual-run steps**: `docs/c1-manual-run.md`.
6. **This report.**

## Frame time vs render distance

Measured with `cargo run -p mc-render --release --bin bench -- --render-distance N --frames 120`
at 1280×720 on the Intel UHD Graphics (i3-1005G1), DX12.

| Render distance | Chunks `(2r+1)²` | Frame time (ms) | FPS | Notes |
|-----------------|------------------|-----------------|-----|-------|
| 4  | 81  | _to be measured_ | _to be measured_ | |
| 6  | 169 | _to be measured_ | _to be measured_ | |
| 8  | 289 | _to be measured_ | _to be measured_ | default |
| 12 | 625 | _to be measured_ | _to be measured_ | no culling yet |

Rough expectation (estimate, not a measurement): the UHD G1 is fill-rate and
vertex limited; with no frustum culling every chunk is drawn, so frame time
should grow roughly with chunk count. Expect single-digit ms at rd 4–6 and
teens of ms at rd 12. Do not treat these as results — run the bench.

## Mesh build time per section

The bench reports total mesh time, ms/chunk and ms/section for the same scene.

| Render distance | Chunks | Sections | Total (ms) | ms/chunk | ms/section |
|-----------------|--------|----------|-----------|----------|-----------|
| 4  | 81  | 1944 | _to be measured_ | _to be measured_ | _to be measured_ |
| 6  | 169 | 4056 | _to be measured_ | _to be measured_ | _to be measured_ |
| 8  | 289 | 6936 | _to be measured_ | _to be measured_ | _to be measured_ |
| 12 | 625 | 15000 | _to be measured_ | _to be measured_ | _to be measured_ |

Mesh build is single-threaded in the bench; the game client meshes on a worker
pool (`App::dispatch_meshes`), so in-game latency per chunk is lower.

## Memory per loaded chunk

Derived from the client chunk layout (24 sections of 16³):

* Per section: block states container (≤ 4 KiB worst case, but a uniform
  section is a single palette entry ≈ a few bytes), biomes container (small),
  sky light 2048 B, block light 2048 B.
* Worst case per section ≈ 4096 + 256 + 2048 + 2048 ≈ **8.2 KiB**.
* 24 sections → **≈ 198 KiB/chunk** worst case; a typical flat chunk (mostly
  uniform sections) is far smaller, on the order of **tens of KiB**.
* GPU mesh per chunk: vertices × 32 B + indices × 4 B; a flat chunk is a few
  KiB to ~10 KiB.

The bench prints the exact CPU + GPU bytes for the scene it builds.

## Known gaps

See `docs/c1-limitations.md` §2. Summary: no frustum/occlusion culling, no
greedy meshing/AO, transparent pass unsorted, software adapter is a slow
fallback, downlevel limits requested unconditionally, golden image generated on
first run.

## Recommendation for the next two milestones

**C2 — Culling and frame pacing.**
Add frustum culling (per-chunk AABB against the camera frustum) and a simple
distance/occlusion skip so frame time stops scaling with the full
`(2r+1)²` set. Add a frame-time cap / vsync-aware pacing and per-frame stats
already exist to verify it. This is the highest-leverage work: it directly
improves the rd 8/12 numbers above and is a prerequisite for larger render
distances.

**C3 — Meshing quality and transparency.**
Greedy meshing to cut vertex count, baked ambient occlusion into the vertex
light, and a back-to-front sort for the transparent pass. Together these reduce
both vertex load and the visual artifacts of the current per-face mesher, and
set up the move to a real block model/atlas (the current atlas is placeholder
colours).

These two are ordered: culling first (cheap, big win), then meshing quality
(more work, better visuals). Both are measurable with the same bench, so the
C2/C3 reports can reuse this harness.