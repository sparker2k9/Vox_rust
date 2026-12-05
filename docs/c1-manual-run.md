# C1 manual run on the laptop (Intel UHD, i3-1005G1)

Exact steps to run the Horizon server and client on this machine, and what the
logs should show. Values in the transcript are examples; your adapter name,
port and timings will differ.

## 0. One-time setup

```powershell
cd C:\Users\Sidharth\Documents\vox_rust\Vox_rust
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1
```

`setup.ps1` installs clippy/rustfmt, checks the MSVC link tool, downloads the
official 26.3 server jar into a temp sandbox, runs the vanilla data generator
(producing `cache/data-generator/reports`), captures the login exchange, builds
the reference world, and finally runs `cargo build --release` and
`cargo test --workspace`.

> Fixed here: `tests/tools/start_vanilla_sandbox.ps1` used
> `$ErrorActionPreference = "Stop"` and then ran `java -version 2>&1`, which
> PowerShell 5.1 turns into a terminating `NativeCommandError`. The script now
> captures that output with `Continue` locally, so the sandbox step no longer
> fails with "server jar download failed".

## 1. Toolchain (important on this laptop)

The repo's CI uses the **MSVC** toolchain (`windows-latest`). On this machine
the default toolchain is `x86_64-pc-windows-gnu`, and wgpu-linked binaries
built with it crash at load (`STATUS_ACCESS_VIOLATION`) before `main` runs â€”
even `horizon-client --help`. Use MSVC and run from a Visual Studio developer
shell so `link.exe` and the Windows SDK are on `PATH`:

```powershell
# One-time: make MSVC the default.
rustup default stable-x86_64-pc-windows-msvc

# Open a developer shell for the installed Build Tools, then:
cd C:\Users\Sidharth\Documents\vox_rust\Vox_rust
cargo build --release
```

If you stay on the GNU toolchain, the server (no wgpu) works, but the client
will not start. This is a known limitation, not a code bug.

## 2. Terminal 1 â€” the server

```powershell
cd C:\Users\Sidharth\Documents\vox_rust\Vox_rust
cargo run -p mc-server --release -- `
  --minecraft-dir "$env:APPDATA\.minecraft" `
  --cache-dir cache/vanilla `
  --view-distance 8
```

Example log (first lines):

```
INFO mc_server: listening addr=0.0.0.0:25565 version=26.3
INFO mc_server: handshake peer=127.0.0.1:51001 protocol=777 next=Login
INFO mc_server: login start peer=127.0.0.1:51001 name=Steve
INFO mc_server: play steady state reached peer=127.0.0.1:51001
```

## 3. Terminal 2 â€” the client

List the adapters first (they are all logged at startup), then pin the Intel
GPU with `--adapter` and the Direct3D 12 backend with `--backend`:

```powershell
cd C:\Users\Sidharth\Documents\vox_rust\Vox_rust
cargo run -p mc-client --release -- `
  --server 127.0.0.1:25565 `
  --username Steve `
  --view-distance 8 `
  --backend dx12 `
  --adapter "Intel UHD"
```

Example log (what to look for):

```
INFO mc_render::adapter: available adapter adapter="Intel(R) UHD Graphics" backend=D3D12 device_type=IntegratedGpu driver="..." software=false
INFO mc_render::adapter: available adapter adapter="Microsoft WARP" backend=D3D12 device_type=Cpu driver="..." software=true
INFO mc_client: GPU adapter selected adapter="Intel(R) UHD Graphics" backend=D3D12 device_type=IntegratedGpu software=false
INFO mc_client: joining server server=127.0.0.1:25565
INFO mc_client: connected to server, negotiating
INFO mc_client: play login entity_id=... view_distance=8 dimension=minecraft:overworld
INFO mc_client: chunks received count=25
INFO mc_client: render device ready format=Bgra8UnormSrgb first frame at 1280x720
INFO mc_client: first mesh uploaded x=0 z=0 quads=...
INFO mc_client: frame stats fps=... draws=... chunks=25 tris=... meshes=25 camera=(...)
```

What each line proves:

* **adapter / backend** â€” `available adapter` lines enumerate every adapter;
  `GPU adapter selected` shows the one chosen. If only `software=true` adapters
  exist you also get a loud `WARN ... only a software (CPU) adapter is
  available`.
* **chunks received** â€” `chunks received count=25` is `(2*8+1)^2 = 289` at
  view distance 8 in the general case; the number grows with the square of the
  view distance.
* **meshes built** â€” `first mesh uploaded` (and the `meshes=` field in
  `frame stats`) shows the mesher produced GPU buffers.
* **first frame drawn** â€” `render device ready ... first frame at WxH` and the
  first `frame stats` line with `draws`/`tris` non-zero.

## 4. Headless benchmark (for the C1 report numbers)

No window needed; run on the same laptop with the MSVC toolchain:

```powershell
cargo run -p mc-render --release --bin bench -- --render-distance 4  --frames 120
cargo run -p mc-render --release --bin bench -- --render-distance 6  --frames 120
cargo run -p mc-render --release --bin bench -- --render-distance 8  --frames 120
cargo run -p mc-render --release --bin bench -- --render-distance 12 --frames 120
```

It prints adapter/backend, mesh build ms/chunk and ms/section, memory per
chunk, and steady-state frame time. Paste the four outputs into
`docs/c1-report.md`.

## 5. Rendering tests

```powershell
cargo test -p mc-render --release
```

The golden test creates `crates/mc-render/tests/golden/headless_scene.png` on
the first run (review and commit it); later runs compare against it with a
per-pixel tolerance. `bind_group_order` and `windowed_render` prove the
`view_proj` fix on the headless and real-window paths.
## Performance and benchmark flags

Client (`horizon-client`):

* `--present fifo|mailbox|immediate` — swap-chain present mode (default
  `fifo`). The supported modes are logged at startup
  (`present mode supported=[...] selected=...`). `immediate` removes the
  vsync wait (tearing); `fifo` caps at the refresh rate.
* `--bench-flight` — fly a scripted 30 s circular route at the chosen
  view distance, then print frame time p50/p95/p99, FPS, and a per-frame CPU
  breakdown (input/network, mesh, overlay, render). Also accepts
  `--width`/`--height` (default 1280×720).
* `--width`/`--height` — window size (default 1280×720).

Bench (`cargo run --release -p mc-render --bin bench`):

* `--horizontal` — use a horizontal camera inside the loaded field (for
  frustum-culling checks) instead of the default downward view.
* `--cull` — enable per-chunk frustum culling (on by default in the client;
  the bench defaults to off so you can compare). With `--horizontal`, culling
  on draws ~98 of 289 chunks at rd 8 vs 289 with it off.
