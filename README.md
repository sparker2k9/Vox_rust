# Horizon

A from-scratch reimplementation of the Minecraft: Java Edition server in
Rust, targeting one-to-one vanilla parity, built and verified in small
milestones.

## Status

* **Milestone 1 — server-list ping**: the vanilla client shows the server
  as online with a custom MOTD, `0/20` players, and the version name and
  protocol number read from the installed game.
* **Milestone 2 — login, configuration, void world**: the real vanilla
  26.3 client can log in (offline mode), complete the configuration
  handshake (registry data, tags, feature flags, known packs), and stand
  in an empty void world with keep-alives and clean disconnects.

| Crate           | Contents                                                                     |
| --------------- | ---------------------------------------------------------------------------- |
| `mc-core`       | Bit-exact `java.util.Random`, MD5/offline UUIDs, VarInt/VarLong, UUID helper |
| `mc-nbt`        | NBT reader/writer: all 13 tag types, gzip/zlib, network NBT, modified UTF-8  |
| `mc-protocol`   | Framing (incl. compression), handshake/login/configuration/play packets, version discovery |
| `mc-server`     | Tokio server: status ping, login → configuration → play state machine        |
| `mc-capture`    | Dev tool: packet-capture proxy, capture summarizer, cache extractor          |

## Build and run

```sh
cargo build --release
cargo run --release -p mc-server
```

Options come from `server.toml` (committed, documented) and CLI flags
which override it:

```
--port <N>             --bind <ADDR>          --motd <TEXT>
--max-players <N>      --view-distance <N>    --gamemode <0|1|2|3>
--online-mode <BOOL>   --compression-threshold <N>
--version-id <ID>      --minecraft-dir <DIR>  --cache-dir <DIR>
```

### Requirements at startup (strict, by design)

1. **Vanilla `versions/26.3/`** in the Minecraft directory
   (`%APPDATA%\.minecraft` by default; `--minecraft-dir` or
   `HORIZON_MINECRAFT_DIR` to override): `26.3.json` and `26.3.jar` must
   exist and the jar's embedded `version.json` must carry the protocol
   number. Fabric/modded profiles are never read.
2. **Capture cache** at `cache/vanilla/` (git-ignored): registry data,
   tags, and the void-chunk join sequence replayed from a capture of your
   own vanilla server. Generate it once with
   `powershell -File tests/tools/run_capture.ps1 -AcceptEula` — this
   downloads the official vanilla 26.3 server jar (sha1-verified from
   Mojang's manifest) into a scratch sandbox at `%TEMP%\horizon-vanilla`,
   runs it in offline mode, and captures a headless login-to-spawn
   session through `mc-capture`. Requires a JDK on PATH (JDK 25+).

If the game files are missing the server fails with a clear error naming
the path it checked. `online-mode = true` is an explicit, logged TODO:
logins are rejected with a clear message.

### Joining with the real 26.3 client (manual verification)

1. Start the server: `cargo run --release -p mc-server`.
2. Launch the vanilla 26.3 client (the `26.3` profile, not a Fabric one).
3. Multiplayer → Add Server → address `localhost` → the list shows it
   **online** with the MOTD, `0/20`, version `26.3`.
4. Join. Offline mode needs no account action (the client may show the
   "insecure server" notice — expected for `online-mode=false`).
5. You spawn in creative mode hovering over the void: double-tap space to
   fly around. The server keeps you connected (keep-alives every 15 s,
   30 s timeout); `disconnect` / timeouts are handled cleanly.

## No-Mojang-files policy

Nothing from the game distribution — code, assets, data, registries — is
committed. Everything game-specific is read at runtime from the user's
own installation (version JSON/jar) or captured from the user's own
vanilla server into git-ignored directories (`captures/`, `cache/`).
The official server jar download in the capture script fetches from
Mojang's official CDN with sha1 verification, like the launcher does,
and stays in the scratch sandbox.

## Testing

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

* **Random parity**: committed fixtures from an independent BigInteger
  reference script, plus a live differential against real Java
  (`tests/java/GenRandomFixtures.java`, runs when a JDK is on PATH).
* **NBT**: byte-level fixtures, round-trips, hostile-input checks.
* **Protocol**: framing (incl. compression), handshake/login/config/play
  codecs; the play Login codec re-encodes the captured packet
  byte-for-byte.
* **Server integration** (`tests/horizon-tests`): scripted clients drive
  login → configuration → play against the real tokio server — packet
  order, keep-alive validation, kicks, concurrent players — using a
  synthetic cache so `cargo test` is hermetic; a conditional test runs
  the same flow against the real capture cache when present.
* **Robustness**: malformed/truncated/oversized packets, garbage and
  fuzzed streams, stalling and mid-state disconnects — the server never
  panics and stays healthy for later clients.
* **Differential**: `docs/m2-differences.md` documents every intentional
  difference from the vanilla capture and every layout not
  capture-confirmed.

## Dependencies (and why)

* `tokio` — async TCP server (requested).
* `flate2` — gzip/zlib for NBT, zlib packet compression, deflate for
  reading `version.json` out of the client jar; pure-Rust backend.
* `serde_json` — version JSON, capture cache files, status response
  (`preserve_order` for byte-stable output).
* `tracing` / `tracing-subscriber` — structured server logging (state
  transitions, unhandled packets with id + hex), as requested.

Everything else (VarInt/VarLong, UUID, MD5, the ZIP central-directory
reader, CRC-32, modified UTF-8, the server.toml subset) is implemented
in-tree.

## Roadmap

* **Milestone 3 (recommended next)**: world foundation — block states and
  the global palette, chunk storage, reading/writing Anvil region files,
  a from-scratch chunk encoder to replace the replayed chunks, and
  player block interaction in the void world.
* **Later**: entity simulation, inventory, commands, online mode.
