# Controlled Scenario Suite

Controlled test cases recorded in Pokémon Mystery Dungeon: Blue Rescue Team to validate `rescue-sim` turn by turn against golden traces (#79).

## Legal hygiene

Only **scenario definitions** (`scripts/scenarios/*.json`) and **input scripts** (`scripts/scenarios/*_inputs.txt`, `verification/v7-trace/*_inputs.txt`) are committed to the repository. Golden trace `.jsonl` files, emulator save states, firmware, and ROM dumps stay out of the repository ([`legal.md`](legal.md)).

## How to record and replay

1. Create the floor-1 save state in `dust` once per ROM/firmware:
   ```sh
   cargo run -p rescue-trace-harness -- capture pmdb.nds --make-state /tmp/tiny_woods_f1.state
   ```
2. Record a scenario trace (example: `movement`):
   ```sh
   cargo run -p rescue-trace-harness -- capture pmdb.nds /tmp/movement.jsonl \
     --state /tmp/tiny_woods_f1.state \
     --scenario movement \
     --turn-inputs verification/v7-trace/movement_inputs.txt \
     --frames 1200
   ```
3. Replay a single trace through `rescue-trace-harness`:
   ```sh
   cargo run -p rescue-trace-harness -- /tmp/movement.jsonl --scenario scripts/scenarios/movement.json
   ```
4. Replay the full suite in `cargo test` by setting `RESCUE_TRACES_DIR` to the directory containing `<scenario>.jsonl` files (or placing them in `tests/fixtures/<sha1>/traces/`). See [`golden-traces.md`](golden-traces.md).

## Scenario catalog

| Scenario | Subsystem | Definition | Turn inputs | Dungeon / Floor | Starting state & seed notes | Expected outcome |
|---|---|---|---|---|---|---|
| `movement` | Movement | [`movement.json`](../scripts/scenarios/movement.json) | [`movement_inputs.txt`](../verification/v7-trace/movement_inputs.txt) | `0` / `0` (Tiny Woods F1) | Floor-1 `dust` state (`--make-state`) with deterministic boot seed | Leader walks Down, Right, Up, Left matching `team[0]` coords and `dungeonRng` |
| `combat_attack` | Combat | [`combat_attack.json`](../scripts/scenarios/combat_attack.json) | [`combat_attack_inputs.txt`](../scripts/scenarios/combat_attack_inputs.txt) | `0` / `0` (Tiny Woods F1) | Floor-1 `dust` state with adjacent wild enemy | Leader regular attacks deal matching damage; wild monster faints on hit 2 |
| `status_effects` | Status | [`status_effects.json`](../scripts/scenarios/status_effects.json) | [`status_effects_inputs.txt`](../scripts/scenarios/status_effects_inputs.txt) | `0` / `0` (Tiny Woods F1) | Floor-1 `dust` state with active status (sleep/burn/paralysis) | Status turn counters decrement and expire on the exact same turn |
| `enemies_ai` | AI & wild turns | [`enemies_ai.json`](../scripts/scenarios/enemies_ai.json) | [`turn_inputs.txt`](../verification/v7-trace/turn_inputs.txt) | `0` / `0` (Tiny Woods F1) | Floor-1 `dust` state with active wild slots | Wild movement, spawns, and AI move choices match every turn |
| `items_money` | Inventory / Poké | [`items_money.json`](../scripts/scenarios/items_money.json) | [`items_money_inputs.txt`](../verification/v7-trace/items_money_inputs.txt) | `0` / `0` (Tiny Woods F1) | Floor-1 `dust` state with Poké placed on floor | Walking onto Poké adds exact amount to `items.money` and clears floor slot |
| `items_pickup_drop` | Inventory / Bag | [`items_pickup_drop.json`](../scripts/scenarios/items_pickup_drop.json) | [`items_pickup_drop_inputs.txt`](../verification/v7-trace/items_pickup_drop_inputs.txt) | `0` / `0` (Tiny Woods F1) | Floor-1 `dust` state with floor item | Picking up and dropping updates `items.bag` and `items.floor` identically |
| `items_berry` | Item use | [`items_berry.json`](../scripts/scenarios/items_berry.json) | [`items_berry_inputs.txt`](../verification/v7-trace/items_berry_inputs.txt) | `0` / `0` (Tiny Woods F1) | Floor-1 `dust` state with berry in bag | Consuming berry restores HP/belly and removes bag slot |
| `items_throw` | Throwing | [`items_throw.json`](../scripts/scenarios/items_throw.json) | [`items_throw_inputs.txt`](../verification/v7-trace/items_throw_inputs.txt) | `0` / `0` (Tiny Woods F1) | Floor-1 `dust` state with throwable item in bag | Thrown item resolves hit/damage or lands on expected tile |
| `map_generation` | Map generation | [`map_generation.json`](../scripts/scenarios/map_generation.json) | [`movement_inputs.txt`](../verification/v7-trace/movement_inputs.txt) | `0` / `0` (Tiny Woods F1) | Floor-1 `dust` state; checks initial `dungeonPreseed` / `tilesSha256` | Generated floor layout hash and RNG states match Blue |
| `level_up` | Level-ups & EXP | [`level_up.json`](../scripts/scenarios/level_up.json) | [`level_up_inputs.txt`](../scripts/scenarios/level_up_inputs.txt) | `0` / `0` (Tiny Woods F1) | Floor-1 `dust` state near level threshold with adjacent wild enemy | Defeating enemy grants EXP and triggers level-up HP/stat gains |
| `recruitment` | Recruitment | [`recruitment.json`](../scripts/scenarios/recruitment.json) | [`natural_recruit_join_inputs.txt`](../verification/v7-trace/natural_recruit_join_inputs.txt) | `11` / `0` (Mt. Steel F1) | Mt. Steel F1 state with recruitable wild enemy and open team slot | Defeating enemy rolls recruitment RNG and adds recruit to `team` |
