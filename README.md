# Horizon

A clean-room **Rust** reimplementation of a Minecraft Java **26.3**
(protocol **777**) server and client.

Horizon is written from the protocol specification and from observations of
the user's own vanilla install. It contains **no Mojang code, assets, data
or captured packets**.

## What is here

| Crate | Role |
| --- | --- |
| `mc-core` | varints, primitives, shared helpers |
| `mc-nbt` | NBT read/write |
| `mc-protocol` | framing, compression, handshake/status/login/configuration/play codecs, version discovery |
| `mc-data` | block-state palette and registries from data-generator reports |
| `mc-world` | paletted storage, chunks, Anvil, world, generator, light, network encoding |
| `mc-server` | the game server |
| `mc-capture` | local proxy and extractor used to observe a vanilla exchange |
| `mc-client-net` | the client's login/configuration/play state machine |
| `mc-client-world` | client-side chunk decode, block updates, voxel raycast |
| `mc-render` | wgpu renderer: mesher, atlas, camera, overlay |
| `mc-client` | the windowed client |
| `tests/horizon-tests` | integration and differential tests |

## Requirements

- Git, Rust stable (`clippy`, `rustfmt`), MSVC Build Tools, JDK 25+
- Minecraft Java **26.3** installed from the official launcher

Full instructions: [`docs/SETUP.md`](docs/SETUP.md).

## Quick start

```powershell
git clone https://github.com/sparker2k9/Vox_rust.git
cd Vox_rust
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1
```

Then, in two terminals:

```powershell
cargo run --release -p mc-server
cargo run --release -p mc-client
```

## The no-Mojang-files policy

**This repository must never contain anything derived from Minecraft**:
no jars, no `assets/` trees, no textures, no `level.dat`, no region
(`.mca`) files, no captured packet logs, no generated reports, no
reference world.

All such data is generated locally into git-ignored folders:

```
cache/       data-generator reports and captured exchanges
captures/    raw captured packet logs
reference/   vanilla reference world (region files)
world/       server runtime world output
```

`scripts/setup.ps1` recreates every one of them. `scripts/check-game-data.ps1`
enforces the rule as a `pre-commit` hook and as a CI step.

## Development

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release
```

Tests that need game data print `skipping: ...` and pass when the data is
absent.

## Disclaimer

Horizon is an independent, clean-room project. It is **not affiliated
with, endorsed by, or sponsored by Mojang Studios or Microsoft**. Minecraft
is a trademark of Mojang Studios. No Mojang code, assets or data are
distributed with this repository; users supply their own legitimately
obtained installation for local generation.