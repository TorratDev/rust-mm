# Differential Testing and Randomness Checks

How `rescue-sim` validates RNG-dependent subsystems (floor generation, spawns, item drops, and combat damage rolls) against Pokémon Mystery Dungeon: Blue Rescue Team (#82).

## Three RNGs in Blue

Blue uses three deterministic generators, all documented in [`re/rng.md`](re/rng.md) and ported bit-exact in [`crates/sim/src/rng.rs`](../crates/sim/src/rng.rs):

| Generator | RAM symbol | Role | Seeded by |
|---|---|---|---|
| `DungeonRng` | `ov_0001::021B3F58` | Floor layout, spawns, item drops, combat rolls | `DungeonPreseed` (forced odd) |
| `DungeonPreseed` | `ov_0001::021B3F5C` | Per-floor seed chain | 24-bit run preseed (`GlobalRng`) |
| `GlobalRng` | `0x020DF704` | Boot/menus, cosmetic variants, preseed | 6-byte MAC seed at `0x027FFCF4` |
| `OtherRng` | `0x020E03F4` | 16-bit LCG (`state * 109 + 1021`) | Static initial `0x348C` |

## 1. Exact seed-matched differential testing

When the seed is known or forced in the emulator:

1. **Floor generation:** `GenerateFloor` (`PortedSteps`) is deterministic given `FloorProperties`, `tileset_type2`, and `DungeonRng::new(floor_seed)`. `rescue-trace-harness` compares `dungeonRng`, `dungeonPreseed`, and `tilesSha256` against Blue traces, and `tests/tests/floor_records_rom.rs` checks real floor records from the ROM.
2. **Spawns and item drops:** `pick_floor_item` and enemy spawn selection consume `DungeonRng` in the exact order documented in [`re/dungeon-generation.md`](re/dungeon-generation.md) and [`re/items.md`](re/items.md).
3. **Damage rolls:** `CalcDamage` consumes `DungeonRng` for the Huge/Pure Power boost roll (`int(100)`), critical hit roll (`int(100)`), and variance roll (`int(0x4000)` -> `(0xE000 + roll) / 0x10000`).

## 2. Distribution testing (chi-square goodness-of-fit)

When interactive emulator runs experience multi-frame `GlobalRng` drift across menus (making exact frame-locked global seeding impractical), outcomes are validated statistically instead of by single-seed equality:

- **Test statistic:** Pearson's chi-square $\chi^2 = \sum_{i=1}^{k} \frac{(O_i - E_i)^2}{E_i}$ over $k$ outcome buckets with $\text{df} = k - 1$ degrees of freedom.
- **Sample size:** $N \ge 2{,}000$ trials (and $E_i \ge 5$ per bucket).
- **Significance threshold ($\alpha = 0.001$):**
  - $\text{df} = 1$: $\chi^2 < 10.828$
  - $\text{df} = 3$: $\chi^2 < 16.266$
  - $\text{df} = 7$: $\chi^2 < 24.322$
  - $\text{df} = 9$: $\chi^2 < 27.877$
  - $\text{df} = 15$: $\chi^2 < 37.697$

## Running the checks

- **CI / offline (no ROM required):**
  ```sh
  cargo test --locked -p rescue-tests --test rng_differential
  ```
- **Local with retail ROM:**
  ```sh
  RESCUE_ROM=pmdb.nds cargo test --locked -p rescue-tests --test rng_differential
  ```
