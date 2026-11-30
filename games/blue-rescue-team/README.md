# Blue Rescue Team scenario for dust's RL environment

`data.json` and `scenario.json` in the format of dust's `frontend/agent/src/scenario.rs`
([TorratDev/dust#12](https://github.com/TorratDev/dust/issues/12)). Supported EUR dump only.

## Variables

All are fixed addresses. The dungeon struct sits at `gDungeon = *(0x020E0788) = 0x02113924`
on the supported dump (structs.md, #163; read again in dust from the #661 floor-1 state, #667).
If that pointer ever differs, every address below except `dungeon_ptr` is wrong.

| Name | Address | Source |
|---|---|---|
| `dungeon_ptr` | `0x020E0788` | `gDungeon` (`G_DUNGEON` in `crates/emu-probe`) |
| `floor` | `gDungeon+0x63D` | 1-based floor number ([turns.md](../../docs/re/turns.md)) |
| `team_leader` | `gDungeon+0x11314` | `teamPokemon[0]` entity pointer (`TEAM`) |
| `leader_species`, `leader_hp`, `leader_max_hp`, `leader_exp` | info slot 0 `+0x02`, `+0x0E`, `+0x10`, `+0x18` | info array `gDungeon+0x68C`, stride `0x1D4` ([structs.md](../../docs/re/structs.md)) |
| `partner_hp` | info slot 1 `+0x0E` | same |

There is no known "enemies defeated" counter in the RE docs. `leader_exp` (written by
`AddExpPoints`, [combat.md](../../docs/re/combat.md)) stands in for it: in the #667 run it rose
by 15, 15, 16 and 7 while the leader attacked, and at no other time. That each rise is a
defeat was not checked against the wild slots.

## Reward and episode end

Reward per step = `100 × Δfloor + 1 × Δleader_exp + 1 × Δleader_hp`: taking the stairs is +100,
a defeat is its EXP, each HP lost is −1 (natural regeneration pays it back, so it nets to zero).
The episode ends when `leader_hp ≤ 0` (the leader fainted) or `gDungeon` is null (the dungeon
was left), and is truncated after 18000 frames. Actions: none, A, B, the 4 directions and the 4
diagonals, held 8 frames each.

## Start states

The state must be taken after the team spawns: `--make-state` alone saves right after the
dungeon setup (frame 24966 in dust), when the leader's info slot is still zero, so
`leader_hp ≤ 0` would end every episode at once. `--settle-frames 160` runs on before saving
(the leader's HP appears about 40 frames after the setup).

States are ROM-derived, so they stay out of git (`docs/legal.md`). `scenario.json` reads
`states/floor1.state`, relative to itself; `states` is ignored by git. Point it at a directory
outside the repository:

```sh
export DUST_HEADLESS=~/Documents/github/dust/target/release/dust-headless
mkdir -p ~/rescue-re/baselines/660/667
rescue-trace-harness capture pmdb.nds --make-state ~/rescue-re/baselines/660/667/floor1.state \
    --firmware desmume-default-fw.bin --settle-frames 160
ln -sfn ~/rescue-re/baselines/660/667 games/blue-rescue-team/states
```

More states in that directory can be added to `start_states`; one is picked per reset.

## Run dust's PPO example

```sh
cd ~/Documents/github/dust/clients/rl
G=~/Documents/github/rust-mm/games/blue-rescue-team
cargo run --release --example ppo --features ppo-example -- \
    --rom ~/Documents/github/rust-mm/pmdb.nds --data $G/data.json --scenario $G/scenario.json \
    --steps 2000 --envs 2
```
