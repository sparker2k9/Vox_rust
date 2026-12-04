# Horizon — setup on a fresh Windows machine

Horizon is a clean-room Rust reimplementation of a Minecraft Java 26.3
(protocol 777) server and client. It contains **no Mojang code, assets or
data**. Everything derived from a Minecraft install is generated locally
into git-ignored folders by `scripts/setup.ps1`.

This page takes a brand-new Windows machine from "nothing installed" to
"server and client running".

---

## 1. Required tools

| Tool | Version | Why | Install |
| --- | --- | --- | --- |
| Git | any recent | clone, hooks | <https://git-scm.com/download/win> |
| Rust | stable, with `clippy` and `rustfmt` | build | <https://rustup.rs> |
| MSVC Build Tools | "Desktop development with C++" + Windows SDK | the `link.exe` rustc needs on Windows | <https://visualstudio.microsoft.com/visual-cpp-build-tools/> |
| JDK | 25 or newer | runs the official 26.3 server jar and data generator | <https://adoptium.net> |
| Minecraft Java | 26.3, installed from the official launcher | textures + client jar for the atlas | <https://www.minecraft.net/download> |

PowerShell 5.1 (bundled with Windows) is enough; PowerShell 7 is optional.

### Verify the toolchain

```powershell
git --version
cargo --version
rustup component list --installed   # must list clippy and rustfmt
java -version                       # must print 25 or newer
```

If `clippy` or `rustfmt` is missing:

```powershell
rustup component add clippy rustfmt
```

If `link.exe` is not found, the MSVC build tools are missing or their
`PATH` entry is absent. Reboot after installing them.

### The Minecraft install

`26.3` must exist under `%APPDATA%\.minecraft\versions\26.3\` with both
`26.3.json` and `26.3.jar`. Install it once from the official launcher.
`scripts/setup.ps1` verifies both files and stops with a clear message if
they are missing.

---

## 2. Clone and generate

Run every command from the repository folder (the one that contains
`Cargo.toml`); the scripts resolve the repo root themselves, but the `cd`
below is the supported starting point:

```powershell
git clone https://github.com/sparker2k9/Vox_rust.git
cd Vox_rust
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1 -AcceptEula
```

`-AcceptEula` accepts the Minecraft EULA (<https://aka.ms/MinecraftEULA>)
for the capture sandbox only. Nothing is accepted silently: without it the
capture stage stops and prints the URL.

`setup.ps1` performs, in order, and stops at the first failure with a
message naming the missing prerequisite:

1. verifies `git`, `cargo`, `rustup`, the **MSVC** toolchain
   (`host: x86_64-pc-windows-msvc`), the rustup PATH order, MSVC build
   tools + Windows SDK, `clippy`, `rustfmt`, `java` and the vanilla 26.3
   install;
2. downloads the official 26.3 **server** jar into
   `%TEMP%\horizon-vanilla` (sha1-verified, never committed) if absent;
3. runs the vanilla data generator into `cache/data-generator/reports`
   (`blocks.json`, `registries.json`);
4. builds the capture tools (`mc-capture`, `capture-bot`);
5. captures a real login-to-spawn exchange into `cache/vanilla`;
6. generates the vanilla reference world into `reference/world`;
7. regenerates the deterministic fixtures in `tests/fixtures`;
8. installs the game-data pre-commit hook (`core.hooksPath = scripts`);
9. runs `cargo build --release` and `cargo test --workspace`.

Useful switches:

```powershell
# skip the two stages that need a running vanilla server.
# WARNING: the server cannot start without cache/vanilla, so -SkipCapture
# is only for building and linting, not for running the server.
powershell -File scripts\setup.ps1 -SkipCapture -SkipReference

# use a Minecraft install in a non-default place
powershell -File scripts\setup.ps1 -AcceptEula -MinecraftDir "D:\Games\.minecraft"
```

Everything it creates is git-ignored: `cache/`, `captures/`,
`reference/`, `world/`, `target/`.

---

## 3. Build and test by hand

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release
```

Tests that need game data print `skipping: ...` and pass when the data is
absent, so a fresh clone without `setup.ps1` still gives a green suite.

---

## 4. Run the server and the client

Use `scripts/dev.ps1` to run cargo from a **normal** PowerShell window. It
puts the rustup shims first (so the MSVC toolchain is used, not a shadowing
GNU one) and loads the MSVC build environment (link.exe, LIB, INCLUDE) via
vcvars, so you do not need a Visual Studio developer shell:

Terminal 1 — the server (default port 25565, flat world, creative):

```powershell
powershell -ExecutionPolicy Bypass -File scripts\dev.ps1 run --release -p mc-server
```

Terminal 2 — the client:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\dev.ps1 run --release -p mc-client
```

> Do **not** run a bare `cargo run` in a normal window on a machine where a
> GNU Rust toolchain is ahead of `%USERPROFILE%\.cargo\bin` on PATH: it builds
> a GNU wgpu binary that crashes with `STATUS_ACCESS_VIOLATION` at load. If you
> prefer, open a "Developer PowerShell for VS 18 BuildTools" and run `cargo run`
> there instead.

Useful client flags:

```
--server 127.0.0.1:25565   server address
--username Steve           player name (1-16 chars)
--view-distance 8          2-32
--fov 70                   30-110
--minecraft-dir <path>     non-default .minecraft
--reports <path>           non-default data-generator reports
--version-id 26.3          vanilla version to read textures from
```

Controls: mouse look, `WASD` fly, `Space`/`Shift` up/down, `Ctrl` sprint,
`1`-`9` hotbar, left click dig, right click place, `F3` debug overlay,
`Esc` release the pointer (press again to quit).

If the window is sky-only, check the console `frame stats` line:
`loaded`, `chunk_draws` and `cam` say which stage is stuck.

---

## 5. The no-Mojang-files policy

The repository must never contain anything derived from Minecraft:

- jars, `assets/` trees, textures, `level.dat`, region (`.mca`) files;
- captured packet logs;
- generated data-generator reports;
- the reference world.

These live only in the git-ignored `cache/`, `captures/`, `reference/`,
`world/` folders and are recreated by `scripts/setup.ps1`.

`scripts/check-game-data.ps1` enforces this. It runs as the
`pre-commit` hook (installed by `setup.ps1`) and as a CI step, and fails
the commit if a staged path is a jar, a region file, `level.dat`, an
`assets/` path, or anything under the ignored cache folders.

To check by hand:

```powershell
powershell -File scripts\check-game-data.ps1            # staged files
powershell -File scripts\check-game-data.ps1 path1 path2   # explicit paths
```

---

## 6. Troubleshooting

| Symptom | Cause | Fix |
| --- | --- | --- |
| `link.exe not found` | MSVC build tools missing | install them, reboot |
| `the MSVC toolchain is required, but rustc reports a different host` | a GNU `rustc`/`cargo` is first on PATH, or the default toolchain is GNU | `rustup default stable-x86_64-pc-windows-msvc`, then move `%USERPROFILE%\.cargo\bin` to the front of PATH (or remove the GNU entry, or `rustup toolchain uninstall stable-x86_64-pc-windows-gnu`) |
| `a non-rustup Rust may be shadowing rustup` | a `cargo.exe`/`rustc.exe` outside `%USERPROFILE%\.cargo\bin` is earlier on PATH | move `%USERPROFILE%\.cargo\bin` to the front of PATH, or remove the other entry |
| client exits with `STATUS_ACCESS_VIOLATION` (0xc0000005) | a GNU `cargo`/`rustc` (ahead of the rustup shims on PATH) built a GNU wgpu binary that crashes at load | run via `powershell -File scripts\dev.ps1 run --release -p mc-client`, or use a VS developer shell |
| `mc-capture.exe missing` even though `target\release\mc-capture.exe` exists | a script hand-counted `Split-Path` levels and looked in `tests\` | fixed: all scripts resolve the repo root via `scripts\common.ps1` (`git rev-parse --show-toplevel` with a `Cargo.toml` walk-up fallback) |
| `the capture stage failed` / EULA message | the Minecraft EULA was not accepted | review <https://aka.ms/MinecraftEULA> and re-run with `-AcceptEula` |
| `vanilla 26.3 is not installed` | launcher install missing | install 26.3 in the launcher |
| `the data generator did not produce blocks.json` | wrong server jar | delete `%TEMP%\horizon-vanilla\server.jar` and re-run |
| tests print `skipping: no reference world` | reference stage skipped | `powershell -File scripts\setup.ps1` |
| client window is sky-only | camera or chunk stage | read the `frame stats` console line |
| commit rejected as game data | a generated file was staged | keep it in `cache/`/`captures/`/`reference/`/`world/` |

### Why the scripts can be run from any directory

`scripts/common.ps1` exposes `Get-RepoRoot`, which every script
dot-sources. It uses `git rev-parse --show-toplevel` and, if that does not
point at a folder containing `Cargo.toml`, walks up from the script's own
location. That is why `run_capture.ps1` and `generate_reference_world.ps1`
(no longer hand-count `Split-Path` levels) find `target\release` and
`reference\` correctly no matter where you launch them.