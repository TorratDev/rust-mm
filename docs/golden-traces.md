# Golden-trace format (schema v3)

A golden trace is the game's state, read from a scripted retail run, once per turn. `pmd-sim` replays the same inputs, and the harness diffs the two turn by turn. The capture scripts (#55) write these files, and `trace-harness` (#56) reads them. This page is the one format both agree on. The Rust types and the reader are in [`crates/trace`](../crates/trace) (crate `rescue-trace`).

Traces are language-neutral fixtures: the capture side may be Lua or Python, the replay side is Rust. The format is JSON Lines, and it is versioned because the RAM fields will grow as [#46](https://github.com/TorratDev/rust-mm/issues/46) (dungeon and entity structs) and [#47](https://github.com/TorratDev/rust-mm/issues/47) (RNG) add them.

## File layout

- A trace is UTF-8 text in JSON Lines: one JSON object per line, `\n` line endings.
- **Line 1 is the header.** It has `schemaVersion`, and a reader that does not know that version stops.
- **Lines 2 onward are turn rows**, in capture order. Blank lines are ignored.
- No raw RAM is stored. Every value is a decoded field, so a file can be shared and diffed without a dump.

### Header

| Key | Type | Meaning | Source |
|-----|------|---------|--------|
| `schemaVersion` | integer | `3` for this version. | this page |
| `rom.sha1` | string | SHA-1 of the ROM file, 40 lowercase hex digits. The trace is valid only for this dump. | [`supported-dumps.md`](supported-dumps.md) |
| `emulator.name` | string | Capture emulator, for example `DeSmuME (py-desmume)`. | the capture script |
| `emulator.version` | string | Emulator version, exactly as it reports itself. | the capture script |
| `scenario` | string | Scenario ID. The input lists below belong to it. | free text, chosen by the author |
| `initialSeed.source` | string | RAM address the boot seed is copied from, 8 hex digits: `027FFCF4`. | [`re/rng.md`](re/rng.md) (Seeding: `SeedRng` at boot, MAC-derived, fixed per console) |
| `initialSeed.bytes` | string | The 6 bytes at `source`, 12 hex digits, read at boot before any input. | [`re/rng.md`](re/rng.md) |
| `inputs.boot` | array of strings | Input lines from power-on until the dungeon is reached. | the input files format below |
| `inputs.turn` | array of strings | Input lines from the first dungeon frame. | the input files format below |

**Input lines** use the format of the input files in [`verification/v7-trace/`](../verification/v7-trace/): `FRAME KEY KEY ...`, where `FRAME` is an integer and the keys are held from that frame until the next line. A lone `-` after the frame releases all keys. Key names: `A B SELECT START RIGHT LEFT UP DOWN R L X Y`, upper case. Comments (`#`) are not allowed in the header. The reader checks each line.

### Turn row

| Key | Type | Meaning | RAM source |
|-----|------|---------|------------|
| `frame` | integer | Frame counter of the capture run. Not RAM. | the capture script |
| `fractionalTurn` | s16 | Turn fraction. | dungeon `+0x650` (`fractionalTurn`), [`re/structs.md`](re/structs.md#dungeon-struct) |
| `runSeed` | u32 | Run preseed (the 24-bit value at `+0x66C`). The name comes from `retail_trace.py`. | dungeon `+0x66C` (`prngPreseed23Bit`), [`re/structs.md`](re/structs.md#dungeon-struct); [`re/rng.md`](re/rng.md) (seeding a dungeon run) |
| `floorSeed` | u32 | Seed for the current floor. | dungeon `+0x670` (`unk3C`, floor seed), [`re/structs.md`](re/structs.md#dungeon-struct); [`re/rng.md`](re/rng.md) |
| `sPRNGState` | u32 | Global LCG state. Recorded but not compared; see [Compared fields](#compared-fields-351). | `020DF704`, [`re/rng.md`](re/rng.md) (global LCG) |
| `dungeonRng` | u32 | Dungeon LCG state. | `ov_0001::021B3F58`, [`re/rng.md`](re/rng.md) (dungeon LCG) |
| `dungeonPreseed` | u32 | Preseed LCG state. | `ov_0001::021B3F5C`, [`re/rng.md`](re/rng.md) (preseed LCG) |
| `team` | array of 4, each an entity or `null` | Team slots. `null` means the pointer is 0 or the entity is not valid. | dungeon `+0x11314` (4 entity pointers), [`re/structs.md`](re/structs.md#dungeon-struct) |
| `wild` | array of entities | Set wild slots only (up to 16). Empty slots are left out. | dungeon `+0x11324` (16 entity pointers), [`re/structs.md`](re/structs.md#dungeon-struct) |
| `tilesSha256` | string | First 16 lowercase hex digits of SHA-256 over the tile grid (35,840 bytes). Stands in for floor state (see Not dumped). See the note below. | dungeon `+0x34B8`, `tiles[32][56]`, 0x14 bytes each, [`re/structs.md`](re/structs.md#dungeon-struct) and [`re/structs.md`](re/structs.md#tile) |
| `actions` | array of action records | The leader's actions chosen during this turn, in order. Empty when the leader does not act. Required in every row. | leader info, see [Action record](#action-record) |
| `items` | object or absent | The item state: `money`, `bag` (20 slots), `held` (one per team slot), `floor` (64 slots, each with `x`, `y` and `item`) and `numItems`. An empty slot is `null`. Absent means not captured, and the row is not compared on items. See [Item state](#item-state-559). | bag `+0x000` and money `+0x234` of the team inventory, held `info+0x5A`, floor `gDungeon+0x113B4`, `numItems` `gDungeon+0x3424` ([`re/items.md`](re/items.md)) |
| `traps` | array of trap objects or absent | Active floor traps (up to 64), each `{ x, y, id, flags, visible }`. Absent when not captured. | `gDungeon+0x114B4` (`traps[64]`, `type == 2`), `info` at `gDungeon+0x3426 + 2*i` ([`re/structs.md`](re/structs.md#moves-items-and-inventory)) |
| `stairs` | `{ x, y }` or absent | Stairs position on the floor. Absent when unset (`-1`) or not captured. | `gDungeon+0xC0BC`, `+0xC0BE` (`s16`), [`re/structs.md`](re/structs.md#dungeon-struct) |

`gDungeon` (`020E0788`, [`re/structs.md`](re/structs.md#dungeon-struct)) is the dungeon pointer that every dungeon offset above is relative to. The trigger that writes a row is `RunFractionalTurn_Async`, at `ov_0001::021411BC` (`TRIGGER` in [`verification/v7-trace/retail_trace.py`](../verification/v7-trace/retail_trace.py); V7 in [`verification.md`](verification.md#v7--scriptable-ds-emulator-for-ram-and-rng-dumps)).

**Entity** (each team and wild slot). The pointer is the entity; `info` is the entity info it points to (`entity+0x70`):

| Key | Type | Meaning | RAM source |
|-----|------|---------|------------|
| `type` | u32 | Entity type; 0 means no entity, 1 monster, 2 trap, 3 item. | entity `+0x00`, `EntityIsValid` (`ov_0001::02142ae4`), [`re/structs.md`](re/structs.md#entity) |
| `x`, `y` | s16 | Position. | entity `+0x04`, `+0x06`, [`re/structs.md`](re/structs.md#entity) |
| `species` | s16 | Species ID. | info `+0x02` (`id`), [`re/structs.md`](re/structs.md#entity-info) |
| `level` | u8 | Level. | info `+0x09`, [`re/structs.md`](re/structs.md#entity-info) |
| `hp` | s16 | Current HP. | info `+0x0E`, [`re/structs.md`](re/structs.md#entity-info) |
| `maxHp` | s16 | Max HP stat. | info `+0x10`, [`re/structs.md`](re/structs.md#entity-info) |
| `speedStage` | s32 | Speed stage (clamped `0..=4`). | info `+0xE0`, `CalcSpeedStage` (`ov_0001::02181e58`), [`re/structs.md`](re/structs.md#entity-info) |
| `belly` | object or absent | `{ whole, frac, maxWhole, maxFrac, empty }`. | info `+0x10E`, `+0x110` (`belly` s16/s16), `+0x112`, `+0x114` (`maxBelly` s16/s16), `+0x118` (`bellyEmpty` bool), [`re/structs.md`](re/structs.md#entity-info) |
| `statuses` | object or absent | Status bytes, turn counters, and `speedUpCounters` / `speedDownCounters` (`[u8; 5]`). | info `+0x99..+0xED`, `TickStatusAndHealthRegen` (`ov_0001::02185c70`), [`re/structs.md`](re/structs.md#entity-info) |
| `moves` | array of 4 or absent | Four move slots, each `{ flags, flags2, id, pp, ginseng }`. | info `+0xF4 + 6*i`, `InitPokemonMove` (`0200b568`), [`re/structs.md`](re/structs.md#moves-items-and-inventory) |

### Action record

Each item of `actions` is one leader action. The game chooses it in `ov_0001::02166B10`, which `ov_0001::02140FAC` (`RunLeaderTurn_Async`) calls. The capture reads the record at `ov_0001::021410D4`, the instruction after that call, from the leader's entity info: team slot 0 (`dungeon+0x11314`), then `entity+0x70`. One leader turn can choose more than one action, so a row can hold several records. The action chooser's behavior is in [`re/turns.md`](re/turns.md) ("For golden traces").

| Key | Type | Meaning | RAM source |
|-----|------|---------|------------|
| `id` | u16 | Raw action id. The schema does not name the ids; the mapping to commands is later work ([#333](https://github.com/TorratDev/rust-mm/issues/333)). | info `+0x42`, [`re/turns.md`](re/turns.md) |
| `direction` | u8, 0 to 7 | The direction the game stored: 0 Down, 1 DownRight, 2 Right, 3 UpRight, 4 Up, 5 UpLeft, 6 Left, 7 DownLeft. It is the game's value, not the held keys. The game can overwrite it during the turn (for example in auto-move), so the raw D-pad does not give it. | info `+0x44`, [`re/io.md`](re/io.md) (Dungeon directions) |
| `param` | u8 | Parameter byte of the action. Its meaning depends on `id` and is not decoded here. | info `+0x46` |
| `slot` | u8 | Move slot the action uses. | info `+0x4C` |

Item actions reuse these fields with item selectors (see [Item actions](#item-actions-559)).

### Item actions (#559, #556)

[`re/items.md`](re/items.md) has the decode. The harness maps the item actions in [`apps/trace-harness/src/actions.rs`](../apps/trace-harness/src/actions.rs):

| Id | Dispatch | `param` | `slot` |
|----|----------|---------|--------|
| `0x08` | `Command::Drop { slot }` (`02173CCC`) | bag selector `1` to `20` (slot `param - 1`) | unused |
| `0x0A` | `Command::Swap(SwapSource)` (`02173A48`) | must be `0x80`, the item underfoot | source: bag selector `1` to `20`, or `0x81` for the held item |
| `0x0C`, `0x0D` | `Command::UseItem { slot }` (`0217371C`) | bag selector `1` to `20` (slot `param - 1`) | unused |
| `0x0B`, `0x27`, `0x41` | `throw_for` -> `GameState::throw_item` (`021732C4`) | bag selector `1` to `20` (slot `param - 1`), or `0x81` held | unused (`direction` gives the throw aim) |

A `param` or source outside those is an `ActionError` with its position, not a skip.

**Matching records to rows.** A row is written when `RunFractionalTurn_Async` starts. The leader's action records of that call come after the row and before the next row, so each record belongs to the last row written. No frame or counter key is needed to match them. A record does not copy `fractionalTurn`, because the game can reset that value during the turn.

**Floor state.** In v1 and v2, floor state was `tilesSha256` only. Version 3 adds `traps` and `stairs` as optional row fields (`items` was added in v2).

**Inventory.** Not captured in v1. The row has no `inventory` key, because rows reject unknown keys (see below). The layout of the team inventory is not yet a verified struct in [`re/structs.md`](re/structs.md#moves-items-and-inventory). A later schema version adds it.

### Note on `tilesSha256`

The name says SHA-256, but `retail_trace.py` writes the first 16 hex digits of the digest (`hexdigest()[:16]`), not all 64. Version 1 keeps that value, so existing captures stay valid. The harness compares the 16-digit string as a whole. A 64-digit value would need a new schema version.

## Compared fields (#351)

Which row fields a replay compares, and why. The list is `SKIPPED_FIELDS` in [`apps/trace-harness/src/lib.rs`](../apps/trace-harness/src/lib.rs); every other field in the table above is compared.

| Field | Replay | Why |
|-------|--------|-----|
| `dungeonRng` | compared, exact, every row | Only the dungeon LCG is stepped by dungeon logic. The display callers do not touch it (the probe found its advance reachable in every pair). See [`re/rng.md`](re/rng.md#during-a-floor-351) P4. |
| `sPRNGState` | skipped | Stepped per frame (2 or 4 steps) and by sprite callers, which the sim has no clock for. Its advance between rows is not explained by the frame count (probe: 255 pairs, hash in [`verification.md`](verification.md#351--global-lcg-callers-during-a-floor)). The gameplay values it produces must be supplied by the trace or snapshot, not drawn. Hidden Power is not yet in the schema; floor-item restore is described below. See [`re/rng.md`](re/rng.md#during-a-floor-351) P4. |
| `dungeonPreseed` | skipped | The preseed generator is not in the snapshot; restore rebuilds it from `floorsEntered`. |
| `runSeed` | skipped | In the snapshot, but not in the comparison list. |
| `floorSeed` | skipped | The snapshot keeps the floor generator's current state, not the seed it started from. |
| `fractionalTurn` | skipped | Game turn fraction (0-23); the sim has no field for it yet. |
| `frame` | skipped | Capture-run frame counter, not game state. |
| `turn` (counter) | skipped | The sim counts commands that take a turn; `fractionalTurn` is a different unit. |
| `tilesSha256` | skipped | A hash over the tile grid; the comparison is per field. |
| entity `type` | skipped | Entity kind; the snapshot does not store it. |
| entity `speedStage` | skipped | Speed stage; the snapshot's entity info leaves it out. |
| entity `belly` | skipped | Captured in v3; not yet compared by `compare_row`. |
| entity `statuses` | skipped | Captured in v3; not yet compared by `compare_row`. |
| entity `moves` | skipped | Captured in v3; not yet compared by `compare_row`. |
| `traps` | skipped | Captured in v3; not yet compared by `compare_row`. |
| `stairs` | skipped | Captured in v3; not yet compared by `compare_row`. |

**Floor-item restore (#556):** `rescue-emu-probe` dumps `items` (`money`, `bag`, `held`, `floor`, `numItems`) in every row, and `start::state_from_row` seeds the sim's `ItemsSnapshot` from row 1 when `row.items` is present. `replay_items` additionally loads `itempara`, `money_values` (`02091FA8`), `UseParams`, and `ThrowParams` from the ROM so money, pickup, drop, use, and throw paths match retail. See [`re/rng.md`](re/rng.md#during-a-floor-351) P4.

## Validation

A reader for version 3 must reject the file if any of these hold:

- the first non-blank line is not a header, or its `schemaVersion` is not `3`;
- `rom.sha1`, `tilesSha256` or `initialSeed.bytes` has the wrong length or is not lower-case hex (for `initialSeed.bytes`, 12 digits);
- `initialSeed.source` is not 8 hex digits;
- `wild` has more than 16 entries, or `traps` has more than 64 entries;
- an input line has a non-numeric frame, no keys, or an unknown key;
- a row or header has an unknown key, or a field has the wrong type. Unknown keys are an error, not ignored, so a new field cannot slip past an old reader;
- a row has no `actions` key;
- an action record has an unknown key, a field of the wrong type, or a `direction` above 7.

The Rust reader (`rescue_trace::read_trace`) checks all of these. The writer (`write_trace`) checks them before it writes.

## Versioning

- `schemaVersion` is an integer. Any change to the header or row keys is a new version. Readers reject versions they do not know; they do not guess.
- Version 3 readers reject version 1 and version 2 files (`TraceError::UnsupportedSchema`). Capture and harness tools move to a new version together.
- Changing what a field means, or its width, is also a new version. The same name with new meaning is not allowed.

## Reproducibility

A capture is reproducible when the same ROM (`rom.sha1`), the same emulator (`emulator.name` and `version`), the same `scenario` and the same input lists give the same rows. Mismatches show up in the header: a file from a different ROM or emulator version is detectable before any row is compared.

Byte-for-byte equality of two files needs one writer. The rows are equal as parsed values when they agree. `retail_trace.py` writes the summary `sha256` of the file, so a repeat run can be checked the same way.

## Status

- The format is at schema v3 and the reader is in `crates/trace`. `rescue-trace-harness capture` (on `dust-headless`, #661) writes the complete trace — header, rows with `actions`, `items`, `traps`, `stairs`, and per-entity `belly`, `statuses`, `moves` — and an in-process read-back check with `rescue_trace::read_trace` (see [`scripts/README.md`](../scripts/README.md)). The historical Python capture script (`scripts/capture_golden.py` / `retail_trace.py`) was removed in #666.
- `items` is captured in `rescue-emu-probe` (`#556`) and validated by `apps/trace-harness/tests/items_trace.rs`.
- `initialSeed` is read from `027FFCF4` in the power-on run, at the first frame where it is set before any input.
- The field widths for `type` (`u32`) and `speedStage` (`s32`) are confirmed against Blue's ARM9 / `ov_0001` (`EntityIsValid`, `CalcSpeedStage`) in [`re/structs.md`](re/structs.md).

## Not dumped

These fields are not in v3 rows. Each is either out of the schema or not documented in `re/` yet, and a capture does not read it:

- The meaning of each action `id` and `param`. The ids are recorded raw; the schema names none of them.
- Entity info fields other than `species`, `level`, `hp`, `maxHp`, `speedStage`, `belly`, `statuses` and `moves` (such as `types`, `abilities`, `exp`, `iq` and `tactic`).
- The Mersenne Twister state (`sStateArray`, `sStateIndex`) and the 16-bit generator in `other_random.c`, whose use is not known yet ([`re/rng.md`](re/rng.md)).
- Save data, sound and graphics. Not part of the game state a trace records.

## Schema v3 emulator check (#352)

Two repeat captures of `verification/v7-trace/movement_inputs.txt` (`--frames 1700`, `--scenario movement`) on `dust-headless` (`b9052c9`) from the Tiny Woods F1 state produced 43 rows each and matched byte-for-byte (`sha256` `b375aeb4cf709d7e2e65627d24a085a8ba3b0e2c5249c06c5947e1e1765e6b58`), passing `rescue_trace::read_trace`:

- `type`: `1` (`u32`, monster entity).
- `speedStage`: `1` (`s32`, normal speed).
- `belly`: leader starts at `{ whole: 100, frac: 0, maxWhole: 100, maxFrac: 0, empty: false }` on row 1 and decreases to `{ whole: 99, frac: 100, ... }` by row 43.
- `statuses`: all 29 status bytes and turn/speed counters decoded cleanly (`0` at floor start).
- `moves`: 4 slots per entity; leader and wild monsters show active slots (`flags: 5`) with valid move IDs and PP, and `0` in unused slots.
- `stairs`: `{ x: 23, y: 8 }` (within the 56 × 32 grid).
- `traps`: `[]` on Tiny Woods F1 (no traps spawned on floor 1).

## Capture tool (`rescue-trace-harness capture`, #661)

Setup and usage: [`scripts/README.md`](../scripts/README.md).

`rescue-trace-harness capture` runs `dust-headless` (from `$DUST_HEADLESS`, else `PATH`; build it in the dust repo with `cargo build --release -p dust-headless`) through `crates/emu-probe`, replacing the retired py-desmume `capture_golden.py` (#660, #666). Make a dust state first:

```sh
export DUST_HEADLESS=~/dust/target/release/dust-headless
rescue-trace-harness capture dump.nds --make-state floor1.state --firmware fw.bin
rescue-trace-harness capture dump.nds movement.jsonl --state floor1.state --firmware fw.bin \
    --turn-inputs verification/v7-trace/movement_inputs.txt --frames 1700 --scenario movement \
    [--turn-reference py-movement.jsonl]
```

`fw.bin` is DeSmuME's built-in firmware (`NDS_InitDefaultFirmware` in libdesmume, MAC `00:09:BF:12:34:56`), written to a file outside the repository. Without it dust's built-in firmware has a zero MAC and the boot seed stays 0. The header says `emulator.name` `dust (dust-headless)`. The header's boot inputs are `boot_to_dungeon.txt`, as with py-desmume.

**Why frame numbers are not enough.** dust runs the same game code with other timing: the boot seed is set 2 frames later, card loads and some scenes take fewer frames, and DeSmuME has lag frames in the dungeon where dust has none. The boot inputs mash Start and A every 30 to 40 frames, so a press that DeSmuME ignored (a text box still printing) lands on a ready box in dust, and the run drifts: with the frame-timed inputs dust got leader species 155 and partner 1 (DeSmuME 158 and 4), another run seed and another floor. The quiz questions, the nature and the run seed come from the global LCG (`sPRNGState`, [`rng.md`](re/rng.md)), which the VBlank handler steps 2 or 4 times a frame (4 while the key sum at `0x020DF89C` has a bit of `0xC2` set) and display code steps more, so they depend on the exact frame of each press.

**The synced boot** ([`apps/trace-harness/src/boot_sync.rs`](../apps/trace-harness/src/boot_sync.rs)). `verification/v7-trace/boot_to_dungeon.sync.txt` is DeSmuME's reference, made once with py-desmume by [`boot_sync_ref.py`](../verification/v7-trace/boot_sync_ref.py) (LCG indices and states and script opcodes, no game data). Its header names the py-desmume and libdesmume versions, the firmware MAC and the ROM SHA-1 it was made with. For each boot input line it gives the LCG index (steps from the boot seed `0xF1EB`) before that frame; it also gives the LCG state at each checkpoint (the 9 calls of `GenerateNewQuestionOrGender` `0206C590`, `RevealPersonality` `0206C394`, the run-seed `Rand32Bit` call `0206DEA8`) and each ground-script opcode dispatch (`02142344`, 603 of them) with its LCG index. `capture --make-state` (and `capture` without `--state`):

- presses each key on the first frame whose LCG index reaches the line's index, and releases it after as many frames as in DeSmuME, so the key sum stays the same;
- checks each LCG checkpoint, and that the script opcodes run in DeSmuME's order and after as many presses (a dispatch within 150 LCG steps of a press may fall on either side of it; timer-driven scripts drift a few frames);
- on a mismatch, rewinds to just before the last press and moves it by up to 8 frames, then the press before it (up to 4 presses back); the presses after a moved one move with it;
- at the run-seed draw, sets `sPRNGState` to DeSmuME's value, if dust's is within 64 LCG steps of it (else the checkpoint fails). The draw follows the dungeon load (a burst of 118 LCG steps), which takes dust about 2 frames less, and no press reaches the LCG there: the key sum already gives 4 steps a frame. In a debug run where the later presses kept DeSmuME's indices (no carried offset), both emulators reached the burst at index 98436, and dust needed 96 steps from its end to the draw against DeSmuME's 104 (draw at 98650, 8 short). This is the only write to game state. It is recorded: the sidecar's `runSeedPinnedFrom` holds dust's own value (`movedPresses` any moved press), the trace header's `emulator.version` ends `; run seed pinned from <state>`, and both paths (`--make-state`, and `capture` without `--state`) print it;
- stops after the draw, once the dungeon exists and the LCG index has passed DeSmuME's at its state frame (98638), and saves the state there.

`--boot-sync none` replays the boot by frame number instead; `--boot-sync FILE` takes another reference (it must be made from the same boot inputs).

**Turn inputs.** The scenario inputs count frames from the state. dust plays a turn in fewer frames than DeSmuME (no lag frames), so over a scenario the frames drift by more than a press interval (30 frames by the 30th row of `movement`). `--turn-reference TRACE` (a capture of the same scenario from another emulator, here the py-desmume baseline) times each press from the row before it in that trace, and each release from its press; only the trace's row frames are read. Without it the inputs are timed from the state.

**Runtime, 2026-11-30 (#661).** dust `b9052c9`, the supported dump, DeSmuME's firmware. `capture --make-state`: every quiz checkpoint matched by LCG timing alone; one script check failed (the text box closed by the A at boot frame 24790 took the press in dust, not in DeSmuME) and pressing it 1 frame earlier fixed it; the run-seed draw was pinned (dust's state `FB433107`, LCG index 98644, DeSmuME's `CA5AFDB9`, 98658: 14 steps: the 8 of the load, plus 6 because the later presses move with the moved one, one frame earlier); state saved at dust frame 24966; 2.5 minutes. With `--turn-reference` the three scenarios against the py-desmume baseline (`compare.py`, all rows):

| Scenario | Rows (py, dust) | Rows equal on game-logic fields | Fields that differ |
|---|---|---|---|
| `turn_inputs` | 256, 256 | 256 | `frame`, `sPRNGState`, `tilesSha256` |
| `movement` | 67, 67 | 67 | `frame`, `sPRNGState`, `tilesSha256` |
| `combat_attack` | 24, 24 | 24 | `frame`, `sPRNGState`, `tilesSha256` |

Leader species 158, partner 4, run seed 16744634 and floor seed 14307067 in both. The three fields left out are timing, not game logic:

- `frame` is the capture's frame counter.
- `sPRNGState` is the global LCG. On a floor it is stepped by the VBlank handler and display code every frame ([`rng.md`](re/rng.md), callers on a floor), so it follows the frame count, which differs (dust has no lag frames). The dungeon LCG, the seeds and the preseed, which drive the floor and the AI, match on every row.
- `tilesSha256` hashes the tile grid, which includes the `+4` byte of each tile. Dumped at the first row of `turn_inputs` in both emulators, the 35840-byte grids differ **only** at tile offset `+4` (1037 of 1792 tiles); terrain, spawn flags and room bytes are equal. `+4` is drawn with `RandInt(4)` from the global LCG (`021492EC`, the graphic variant in [`rng.md`](re/rng.md), there a red hypothesis), so it follows the frame count too. Two py-desmume runs from the same state already differ there (`85c928743ae9e792` in `turn_inputs`, `52da45b7b2e67f9b` in `movement`).

Without `--turn-reference`, `turn_inputs` still matches on all rows; `movement` matches 31 rows (then a D-pad press lands on another turn) and `combat_attack` 23 (the 24th row's action falls inside dust's 800 frames and outside DeSmuME's). Not checked: other firmware or MACs, other boot input files (a new one needs a new sync file from py-desmume), and whether a dust-only scenario without a reference trace reproduces DeSmuME (it does not need to).

**dust notes.** An exec hook registered before `Emu::load_state` did not fire on overlay code (`0x02142344`); register hooks after loading a state. `Emu` removes its hooks when it drops, so its `dust-headless` exits (a handler holds a session clone).

## Leader-only replay (#348)

`rescue-trace-harness` compares every field of a row by default ([`Scope::All`](../apps/trace-harness/src/lib.rs)). A leader-only mode, `Scope::Leader` (`replay_with`), compares `team[0]` only: its position, species, level, HP and max HP. The belly is not in the trace, and the other monsters and the RNG are left out. The clock rules are the same in both modes.

**Why the full match waits for #73.** On the movement trace, every row the replay compares that differs is a monster turn: the wild monsters move and draw RNG each leader turn, and the ally follows and is attacked. The sim does not run those turns yet (enemy AI and wild movement, [#73](https://github.com/TorratDev/rust-mm/issues/73)). The leader itself matches on every compared row. The all-field match stays the gate for #73; the leader-only test is a check on the leader, not a claim that the floor replay matches.

**Floor.** The row has no floor id or tile grid that the sim can compare. The replay uses the floor the scenario gives (`--scenario`, or the test's scenario file), and a move the floor refuses shows as a leader divergence (`team[0].x` or `.y`). The tile hash is not compared (it needs the sim's walkable masks, [#366](https://github.com/TorratDev/rust-mm/issues/366)).

**Gate rows and the start.** A row is compared at the sim's clock, as the replay above describes. Before any command has run, a gate row on another clock is compared rather than reported as a `fractionalTurn` difference: the sim has not run to its first gate yet (the first row of the movement trace is on turn 0, and the first gate is 3).

**The trace-gated test.** `apps/trace-harness/tests/movement_trace.rs` runs the leader-only replay on a local trace. It skips (prints `SKIPPED`, passes) unless `RESCUE_TRACE_MOVEMENT` names the trace. With it set, the test needs:

- `RESCUE_TRACE_MOVEMENT_SCENARIO`: the scenario file for the trace (`{"dungeonId":0,"floorId":0}` for the movement trace).
- `RESCUE_ROM`, or `rom_path` in `rescue.toml`: the trace's own dump (SHA-1 `6f01887356268de39085df01490347bbcc3aa330`, see [`supported-dumps.md`](supported-dumps.md)). The test fails if it is missing or another dump.

It fails on a divergence or a sim gap, and passes with a match over every trace row. Keep the trace out of the repository. Do not commit it or anything derived from it, except the test.

**How to capture the movement trace** (from your own dump, into a folder outside the repository):

```
py scripts\capture_golden.py C:\roms\dump.nds --make-state C:\work\floor1.sav
py scripts\capture_golden.py C:\roms\dump.nds C:\work\movement.jsonl --state C:\work\floor1.sav --turn-inputs verification\v7-trace\movement_inputs.txt --frames 1700
```

Then run the test (PowerShell):

```
$env:RESCUE_ROM = "C:\roms\dump.nds"
$env:RESCUE_TRACE_MOVEMENT = "C:\work\movement.jsonl"
$env:RESCUE_TRACE_MOVEMENT_SCENARIO = "C:\work\movement.scenario.json"
cargo test -p rescue-trace-harness --test movement_trace -- --nocapture
```

The scenario file holds `{"dungeonId":0,"floorId":0}`. With `--nocapture`, a run that compared the trace prints `no leader difference over N trace rows`; a run that skipped prints `SKIPPED`. Check that it did not skip.

### Extended movement scenario (#521)

[`verification/v7-trace/movement_extended_inputs.txt`](../verification/v7-trace/movement_extended_inputs.txt) is a second Tiny Woods F1 movement scenario that covers what `movement_inputs.txt` leaves out: waiting turns (`A B`, `id == 1` at rows 12 and 96), 9 diagonal steps (`R` + D-pad, directions `3`, `5`, and `7`), a blocked move into the left room wall at `(16, 22)` (`1860 LEFT` into `x = 15`), a longer run (`152` rows over `2800` frames), and reaching the stairs at `(23, 8)` (row 149).

**Capture (`dust-headless`, `b9052c9`):**

```sh
rescue-trace-harness capture dump.nds movement_extended.jsonl --state floor1.state --firmware fw.bin \
    --scenario movement_extended --turn-inputs verification/v7-trace/movement_extended_inputs.txt --frames 2800
```

Two repeat captures produced `152` rows each and matched byte-for-byte (`sha256` `0e28b4dde45aad29aa229cc6af6357ff22cc8ef815c2ff6803a783f6e003b0e9`).

**Replay results:**

- `items_trace` (`replay_items`, `Scope::All` with `CombatSetup`, `pin_wild`, and ROM item tables): matches every field (`dungeonRng`, `team`, `wild`, `items.money` 4 -> 22, `items.bag`, `items.floor`, `items.numItems`) through row 19 and diverges at **row 20** (frame `1259`, `fractionalTurn` `19`): `team[0].hp` expected `26`, actual `24` (`dungeonRng` matches). Cause (`[blue-verified]`, `ov_0001::0217bd94`): `CalcDamage` zeros `critChance` when `attacker` is a wild monster (`info + 0x06 != 0`), whereas `crates/sim` applies `mv.crit_chance` and turns the roll of `1` into a 1.5x critical hit; tracked in [#736](https://github.com/TorratDev/rust-mm/issues/736).
- `enemies_trace` (`replay_enemies`, `Scope::All` without `item_tables`) and the CLI (`rescue-trace-harness movement_extended.jsonl --scenario scripts/scenarios/combat_attack.json`): stop earlier at **row 12** (frame `1031`, `fractionalTurn` `11`) on `items.money` (`expected 22, actual 4`) because those entry points do not load `money_values` from the ROM.
- `movement_trace` (`Scope::Leader`, without `CombatSetup`): stops at **row 20** (`team[0].hp` expected `26`, actual `30`) because wild combat is not run in `Scope::Leader`.

## Golden trace with enemies present (#488)

**Schema check.** v1 rows already hold what the slice needs: the wild slots (`wild`, entity fields), the team, the dungeon RNG on every row, `fractionalTurn` and the leader's actions. The floor-1 movement capture has three wild monsters from row 1, so it is the trace with enemies present; no new field was added. What the comparison cannot yet separate is which monster drew which RNG value: rows give the generator once per fractional turn, not per draw.

**Test.** `apps/trace-harness/tests/enemies_trace.rs` replays a local trace with every field compared ([`Scope::All`](../apps/trace-harness/src/lib.rs)). It skips (prints `SKIPPED`, passes) unless `RESCUE_TRACE_ENEMIES` names the trace. It needs `RESCUE_TRACE_ENEMIES_SCENARIO` and `RESCUE_ROM` as the movement test does. The capture is the movement capture above (`verification/v7-trace/movement_inputs.txt`, `--frames 1700`).

**Result.** The replay stops at row 16 (frame 667, `fractionalTurn` 15): `dungeonRng` differs, expected 3272943824, actual 3036396926, and `team[1].hp` differs, expected 26, actual 30. Rows 8 to 15 match since #504 (one team pick per pass; the partner's second pick is the phase-2 rerun). Row 16 is the wild attack on the partner (#505, the known P-D1b gap), which the sim does not make yet. This is not fixed here.

**Partner move pick (#507).** The partner now picks by weight (Growl 10, Scratch 25, regular entry 30, `Int(65)`), draws the target pick only on a move entry, and its Growl goes through the effect path. The replay still stops at row 16: `dungeonRng` differs (expected 3272943824, actual 4146663971) and `team[1].hp` differs (expected 26, actual 29). `wild[0].hp` now matches (the partner's roll 8 is Growl). What is left is not the wild Tackle's damage. [blue-verified] (raw-value match against `p2.json` and `507-p3.txt`, `P3 557 ... ret 1`): the wild monster does not use Tackle at row 16. Its `Int(45)` rolls 27 in the sim (game: 1, Tackle), because the sim makes the end-of-turn `Int(100)` at `02186894` right after each monster's action, while the game makes it later: in batches (frames 424 and 454), and with one draw between the partner's Growl and the wild pick (frame 557). The wild pick therefore lands on the regular attack (1 damage, partner HP 29 vs 26). The fix (place the end-of-turn draw where the game makes it) is [#510](https://github.com/TorratDev/rust-mm/issues/510).

**Wild attacker level term (#512).** A wild attacker's term in `CalcDamage` is `attack / 3` (raw attack stat after a second `CalcStatBoosts` pass, 48.16 divide, not truncated; `0217bd94`), not `level * 2 / 3`. [export-verified] With it row 16 matches (`team[1].hp` 26). The replay now stops at row 32 (frame 1294, `fractionalTurn` 7): `team[1].hp` expected 21, actual 20. Cause: the sim did not regenerate the partner.

**Partner regeneration (#514).** A team partner runs the same `TickStatusAndHealthRegen` HP block as the leader, once per team pass (`02140BA0`, not the recalc cycle), through one shared gate. [runtime-verified] Partner species 4 (max HP 30, speed 200) gains 1 HP at its 7th tick (frame 1270). With it row 32 matches, and the replay shows no difference over all 67 trace rows of the local capture (every field, gate rows compared); nothing is left to diverge on this capture. The swap pass still runs the status tick only, and the recalc pass still repeats the status tick (P-R32e, open).

## Combat replay (#424)

`rescue_trace_harness::combat::replay_combat` replays the leader's Regular Attacks with the sim's combat (`step_with`), and compares the leader and the target on each row. The tables are read from the dump, as `apps/game/src/combat.rs` reads them, and the start state gets each monster's species types, abilities and regeneration speed (`EntityInfo::apply_species`).

**What is compared, and what is not (#73).** The other monsters' turns are not run, so the replay sets the target's position from the trace before each row, and it sets the leader's HP from the trace when the trace's HP changed since the row before (a monster's hit). The target's position is not a check. Compared on every row: the leader (every field) and the target's species, level, HP and max HP, or its absence after the kill. The dungeon RNG is not compared on attack rows (moved to [#73](https://github.com/TorratDev/rust-mm/issues/73)). An attack with no monster on its tile is not modelled by the sim, so the replay applies it as a wait (the turn passes either way; the clock is still compared).

**The inputs.** `scripts/scenarios/combat_attack_inputs.txt` is the turn-input file: A every 30 frames, 26 presses, from the floor-1 save state. The scenario is `scripts/scenarios/combat_attack.json` (`{"dungeonId":0,"floorId":0}`).

**How to capture the combat trace** (from your own dump, into a folder outside the repository):

```
py scripts\capture_golden.py C:\roms\dump.nds --make-state C:\work\floor1.sav
py scripts\capture_golden.py C:\roms\dump.nds C:\work\combat.jsonl --state C:\work\floor1.sav --turn-inputs scripts\scenarios\combat_attack_inputs.txt --frames 800 --scenario combat_attack
```

Then run the test (PowerShell):

```
$env:RESCUE_ROM = "C:\roms\dump.nds"
$env:RESCUE_TRACE_COMBAT = "C:\work\combat.jsonl"
$env:RESCUE_TRACE_COMBAT_SCENARIO = "scripts\scenarios\combat_attack.json"
cargo test -p rescue-trace-harness --test combat_trace -- --nocapture
```

The test skips (prints `SKIPPED`, passes) unless `RESCUE_TRACE_COMBAT` names the trace. With it set it needs `RESCUE_ROM` (or `rom_path` in `rescue.toml`) for the trace's own dump, and it fails on a divergence or a sim gap. Keep the trace out of the repository.

## Item state (#559)

The item fields are the optional `items` key of each row (`crates/trace`, `ItemsRow`). `compare_row` reports each differing item field as a diff, with paths such as `items.money`, `items.bag[3].qty`, `items.held[0]` and `items.floor[5].x`. The sim's side is `DungeonSnapshot::items` (`ItemsSnapshot`), which a snapshot and restore carry.

**Golden trace for items (#559).** `replay_tests::item_trace_replays_pickup_drop_swap_and_money` (`apps/trace-harness/src/replay_tests.rs`) runs one synthetic self-check script, while the retail captures and ROM-backed verification live in [`apps/trace-harness/tests/items_trace.rs`](../apps/trace-harness/tests/items_trace.rs) (#556, below).

**Schema version.** The `items` key is optional and read by the current reader only. A reader that denies unknown keys (the v2 reader does) rejects a row that has it, so a capture that writes `items` needs the reader it was written for.

## Item scenarios (#556)

`rescue_trace_harness::combat::replay_items` checks Tiny Woods F1 item scenarios end-to-end against `dust-headless` retail captures with `Scope::All` (including `dungeonRng`, `team`, `wild`, `items.money`, `items.bag`, `items.held`, `items.floor`, and `items.numItems`). `CombatSetup::from_rom` reads `itempara` from `system.sbin`, the 100-entry `money_values` table (`0x02091FA8` in ARM9), `UseParams` (`0x021AA248` / `0x021AA240` Oran, `0x021AA238` / `0x021AA230` Sitrus, `0x021AA22C` Life Seed, `0x021AA200` Ginseng in `ov_0001`), and `ThrowParams` (`0x021AA268` hit chance, `species.byte_33`).

Tiny Woods F1 starts with `gDungeon+0x64C == 0` (bag locked) and three Poké floor items, so `items_money` uses the untouched `floor1.state` while the other three scenarios pass `--poke-bag ID:QTY` (repeatable) to `rescue-trace-harness capture`, which writes `[1, qty, id]` to bag slots and opens `gDungeon+0x64C = 1` at frame 60. Because standing still for a Drop lets the wild Nincada at `(22, 23)` reach the partner (`(19, 25)`), `items_pickup_drop` seeds a Stick in slot 0 and throws it on turn 1 (`--poke-bag 1:1 --poke-bag 0x52:0`) to clear Nincada before placing and re-picking the Apple cleanly.

| Scenario | Input file | `--poke-bag` | Frames | Rows | Result (`Scope::All`) |
|----------|------------|--------------|--------|------|-----------------------|
| `items_money` | [`verification/v7-trace/items_money_inputs.txt`](../verification/v7-trace/items_money_inputs.txt) | none (natural Poké qty 4 -> 22) | `1100` | 16 | Match (0 diffs) |
| `items_pickup_drop` | [`verification/v7-trace/items_pickup_drop_inputs.txt`](../verification/v7-trace/items_pickup_drop_inputs.txt) | `1:1`, `0x52:0` (Stick, Apple) | `2500` | 28 | Match (0 diffs) |
| `items_berry` | [`verification/v7-trace/items_berry_inputs.txt`](../verification/v7-trace/items_berry_inputs.txt) | `0x38:0` (Sitrus Berry, 30/30 -> 32/32) | `1000` | 12 | Match (0 diffs) |
| `items_throw` | [`verification/v7-trace/items_throw_inputs.txt`](../verification/v7-trace/items_throw_inputs.txt) | `1:2` (2 Sticks: hit/KO + miss/land) | `1600` | 12 | Match (0 diffs) |

**Capture commands** (outside the repository, with `$env:DUST_HEADLESS` pointing to `dust-headless` at `DUST_REV`):

```powershell
cargo run -p rescue-trace-harness -- capture C:\roms\pmdb.nds --make-state C:\work\floor1.state --firmware C:\work\fw.bin
cargo run -p rescue-trace-harness -- capture C:\roms\pmdb.nds C:\work\items_money.jsonl --state C:\work\floor1.state --firmware C:\work\fw.bin --scenario items_money --turn-inputs verification\v7-trace\items_money_inputs.txt --frames 1100
cargo run -p rescue-trace-harness -- capture C:\roms\pmdb.nds C:\work\items_pickup_drop.jsonl --state C:\work\floor1.state --firmware C:\work\fw.bin --scenario items_pickup_drop --turn-inputs verification\v7-trace\items_pickup_drop_inputs.txt --poke-bag 1:1 --poke-bag 0x52:0 --frames 2500
cargo run -p rescue-trace-harness -- capture C:\roms\pmdb.nds C:\work\items_berry.jsonl --state C:\work\floor1.state --firmware C:\work\fw.bin --scenario items_berry --turn-inputs verification\v7-trace\items_berry_inputs.txt --poke-bag 0x38:0 --frames 1000
cargo run -p rescue-trace-harness -- capture C:\roms\pmdb.nds C:\work\items_throw.jsonl --state C:\work\floor1.state --firmware C:\work\fw.bin --scenario items_throw --turn-inputs verification\v7-trace\items_throw_inputs.txt --poke-bag 1:2 --frames 1600
```

Each scenario was captured twice and verified byte-for-byte identical by SHA-256 (`7bd6e2bbda269843`, `b3a1a81404d9e03a`, `4b45cf19752d9c6f`, `5b36d8029a45ec37`). Run [`apps/trace-harness/tests/items_trace.rs`](../apps/trace-harness/tests/items_trace.rs) with:

```powershell
$env:RESCUE_ROM = "C:\roms\pmdb.nds"
$env:RESCUE_TRACE_ITEMS_MONEY = "C:\work\items_money.jsonl"
$env:RESCUE_TRACE_ITEMS_PICKUP = "C:\work\items_pickup_drop.jsonl"
$env:RESCUE_TRACE_ITEMS_BERRY = "C:\work\items_berry.jsonl"
$env:RESCUE_TRACE_ITEMS_THROW = "C:\work\items_throw.jsonl"
cargo test -p rescue-trace-harness --test items_trace -- --nocapture
```

## Links

- Epic and tasks: [#54](https://github.com/TorratDev/rust-mm/issues/54), parent [#5](https://github.com/TorratDev/rust-mm/issues/5).
- Feeds: capture scripts [#55](https://github.com/TorratDev/rust-mm/issues/55), harness [#56](https://github.com/TorratDev/rust-mm/issues/56), replay [#80](https://github.com/TorratDev/rust-mm/issues/80).
- Dungeon layout: [`re/structs.md`](re/structs.md). RNG: [`re/rng.md`](re/rng.md). Symbols: [`symbols.md`](symbols.md).
- Legal: traces hold decoded state from the user's own dump; see [`legal.md`](legal.md). Test fixtures are synthetic.
