# Milestone 2 — login, configuration, void world: differences from vanilla

Everything here is checked against the captured vanilla 26.3 exchange
(protocol 777), produced by `tests/tools/run_capture.ps1` from the user's
own vanilla server, plus the public protocol documentation snapshot in
`cache/protocol-notes-26.3.md` (regenerated at capture time).

## Verified identical (capture or live differential)

* **Status response shape**: byte-aligned with the vanilla 26.3 server's
  captured response — bare-string `description`, alphabetical keys
  (`description`, `players` (`max`, `online`), `version`). Found by
  capturing a vanilla status ping and diffing after a real client
  rejected the earlier `{"text": ...}` component form.
* **Dual-stack listener**: the server binds both `0.0.0.0` and `[::]`
  when the bind address is unspecified, because Java clients resolving
  `localhost` may dial `::1` first (a Java-only IPv4 listener causes
  "Connection refused: getsockopt" client-side).

* **Framing**: VarInt length prefix; after Set Compression the
  `[packet length][data length][zlib data]` envelope with a 0 data length
  for sub-threshold packets. Caps: 2^21−1 frame, 2^23 decompressed.
* **Login**: Login Start (name + client UUID), Set Compression
  (threshold 256), Login Success (Game Profile: UUID + name + empty
  property list, then a random Session ID UUID), Login Acknowledged.
* **Configuration order**: Plugin Message (brand) → Feature Flags
  (`["minecraft:vanilla"]`) → Select Known Packs → *client answer* →
  32× Registry Data → Update Tags → Finish Configuration → client
  Acknowledge Finish Configuration. Registry/Tags bytes are replayed
  verbatim from the capture.
* **Play join order**: Login (play) → Change Difficulty → Player
  Abilities → Set Held Item → Synchronize Player Position → Set Default
  Spawn → Game Event 13 (start waiting for chunks) → Set Ticking State →
  Step Tick → Set Center Chunk → Post Effects → Set Container Content →
  ... → 6 paced Chunk Batch Start / 49× Chunk Data and Update Light /
  Chunk Batch Finished → Update Attributes.
* **Play Login fields**: the full 21-field 26.3 layout (including the
  new Sea Level VarInt); re-encoding the captured packet is
  byte-identical (unit test).
* **Synchronize Player Position**: teleport id 1, spawn (8.5, −64, 8.5),
  zero velocity, absolute flags — captured values.
* **Confirm Teleportation (26.3 change)**: the client echoes the
  resulting X/Y/Z/yaw/pitch after the teleport id; the server validates
  the teleport id.
* **Text components**: NBT-encoded in configuration/play Disconnects
  (bare string tag for plain text); JSON text component in the
  login-state Disconnect; JSON in the status response.
* **Chunk data**: 49 real vanilla void chunks (heightmaps, paletted
  sections with the new fluid count, light masks) replayed byte-for-byte
  at the captured coordinates; the client accepts them unchanged.
  (Superseded in M3: the server now generates void chunks from the world
  with its own encoder — see `docs/m3-chunk-format.md`. The M2 byte-for-byte
  replay claim no longer holds.)
* **mc-core JavaRandom**: verified bit-exact against the real JDK
  (`tests/java/GenRandomFixtures.java` differential test — runs whenever
  a JDK is on PATH; JDK 27 confirmed here, including nextGaussian).

## Intentional differences (documented deviations)

1. **Registry/chunk data is replayed, not generated.** Registry Data,
   Update Tags, and the void chunks are byte-for-byte replays of the
   captured vanilla session, cached in the git-ignored `cache/vanilla/`.
   This maximizes parity for the join flow. A from-scratch chunk encoder
   (with block-state palettes built from runtime data) was Milestone 3;
   M3 implemented it, so the server now generates void chunks from the
   world instead of replaying the captured chunk bytes.
2. **Chunk batch pacing is not enforced.** Vanilla waits for each
   `chunk_batch_received` reply before the next batch; we send the whole
   captured burst at once and tolerate the replies. The vanilla client
   accepts this.
3. **No Player Info Update packets.** The capture contains the bot's
   tab-list entries; we drop them, so the tab list stays empty (the
   joining player sees no self entry). Harmless for the void world;
   revisit with real player entities.
4. **Server Data is not replayed** (it advertises the sandbox MOTD).
5. **Brand is `Horizon`**, not `vanilla` — honest branding; the client
   only displays it.
6. **Known Packs reply is accepted but ignored**: we always send the
   complete Registry Data regardless of what the client claims to know.
7. **Update Time is not sent yet** (vanilla sends it every 20 ticks); the
   client shows a frozen time in the void. No gameplay impact.
8. **Single player entity id (1) for everyone** and no entity simulation;
   fine for one player in an empty void, wrong for multiplayer combat.
9. **Keep-alive is vanilla-lenient**: one outstanding keep-alive, kick
   only after the reply timeout (30s default). Mismatched/stale replies
   are dropped rather than kicking.
10. **Movement packets are accepted but not simulated** — the player
    hovers at the teleport point (creative abilities with allow-flying
    are sent); no anti-cheat, no world interaction yet.
11. **Login compression is optional** — sent with the configured
    threshold (default 256, vanilla's); a threshold < 0 disables it.

## Layouts NOT confirmed by capture (from documentation only)

These are implemented from the public protocol notes
(`cache/protocol-notes-26.3.md`) but the capture never exercised them;
each is written so a decode failure degrades to a logged unknown packet,
never a crash:

* **Serverbound Client Information** field order (locale → view distance
  → ... → particle status) — the bot never sent it; the real client does.
* **Serverbound Ping Request / clientbound Pong Response** payloads —
  the payload is echoed byte-for-byte without parsing.
* **Player Abilities flags for non-creative gamemodes** (survival 0x00,
  spectator 0x07) — only the creative value (0x0D) was captured.
* **Feature Flags for non-vanilla feature sets** — only
  `["minecraft:vanilla"]` was captured.
* **Clientbound Ping (0x3E) is never sent** by our server; the serverbound
  Pong path exists but is unexercised.

## Robustness behavior (differs from vanilla by design)

Decode failures, oversized frames, and garbage streams disconnect the
client with a generic NBT/JSON Disconnect after logging (state, packet
id, hex preview). Vanilla kicks with specific translation keys; matching
those exactly is future work.
