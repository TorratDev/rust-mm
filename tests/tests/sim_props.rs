//! Property tests for `rescue-sim` invariants (#81).

use std::collections::VecDeque;

use proptest::prelude::*;
use rescue_sim::command::{Command, Direction, MenuAction};
use rescue_sim::floor::{
    Floor, HEIGHT, TERRAIN_FLOOR, TERRAIN_IMPASSABLE_WALL, TERRAIN_TYPE_MASK, WIDTH,
};
use rescue_sim::floor_gen::{FloorProperties, GenState, PortedSteps, UNSET, generate_floor};
use rescue_sim::items::{BAG_SLOTS, Item, MONEY_CAP, SwapSource};
use rescue_sim::rng::DungeonRng;
use rescue_sim::state::{EntityInfo, GameState, Monster, MoveSlot};

const ALL_DIRS: [Direction; 8] = [
    Direction::Down,
    Direction::DownRight,
    Direction::Right,
    Direction::UpRight,
    Direction::Up,
    Direction::UpLeft,
    Direction::Left,
    Direction::DownLeft,
];

fn arb_direction() -> impl Strategy<Value = Direction> {
    (0..8usize).prop_map(|i| ALL_DIRS[i])
}

fn arb_menu_action() -> impl Strategy<Value = MenuAction> {
    prop_oneof![
        Just(MenuAction::Up),
        Just(MenuAction::Down),
        Just(MenuAction::Left),
        Just(MenuAction::Right),
        Just(MenuAction::Confirm),
        Just(MenuAction::Cancel),
    ]
}

fn arb_command() -> impl Strategy<Value = Command> {
    prop_oneof![
        arb_direction().prop_map(Command::Move),
        arb_direction().prop_map(Command::Run),
        arb_direction().prop_map(Command::Attack),
        (0u8..6, prop::option::of(arb_direction()))
            .prop_map(|(slot, direction)| Command::UseMove { slot, direction }),
        (0u8..25).prop_map(|slot| Command::UseItem { slot }),
        (0u8..25).prop_map(|slot| Command::Drop { slot }),
        prop_oneof![Just(SwapSource::Held), (0u8..25).prop_map(SwapSource::Bag),]
            .prop_map(Command::Swap),
        Just(Command::Wait),
        arb_menu_action().prop_map(Command::Menu),
    ]
}

fn open_floor() -> Floor {
    let mut floor = Floor::new();
    for y in 1..(HEIGHT as i32 - 1) {
        for x in 1..(WIDTH as i32 - 1) {
            floor.tile_mut(x, y).unwrap().terrain = TERRAIN_FLOOR;
        }
    }
    floor
}

fn base_leader(pos: (i16, i16)) -> Monster {
    Monster {
        pos,
        visible: true,
        info: EntityInfo {
            species: 1,
            apparent_species: 1,
            not_team_member: false,
            is_team_leader: true,
            level: 8,
            iq: 0,
            hp: 40,
            max_hp: 40,
            attack: [12, 12],
            defence: [6, 6],
            offensive_stages: [10, 10],
            defensive_stages: [10, 10],
            accuracy_stage: 10,
            evasion_stage: 10,
            types: [0, 0],
            abilities: [0, 0],
            moves: [MoveSlot::default(); 4],
            speed_up: [0; 5],
            speed_down: [0; 5],
            direction: 0,
            belly: 100_000,
            belly_empty: false,
            regen_acc: 0,
            status: Default::default(),
            regen_speed: 0,
            exp: 0,
            exp_gained: 0,
            iq_skills: 0,
            bide_move_slot: 0,
            exposed: false,
        },
    }
}

fn seeded_dungeon_state(seed: u32) -> GameState {
    let floor = open_floor();
    let leader = base_leader((10, 10));
    let mut partner = base_leader((9, 10));
    partner.info.is_team_leader = false;
    partner.info.species = 4;

    let mut state = GameState::in_dungeon(seed, floor, vec![leader, partner], 2)
        .expect("valid dungeon state")
        .with_floors(vec![[0u8; 0x1C]; 3]);
    state.bag_mut().add(Item::new(0x41, 1));
    state.bag_mut().add(Item::new(0x42, 1));
    state.bag_mut().add_money(250);
    state
}

fn assert_sim_invariants(state: &GameState, prev_turn: &mut u32) {
    let snap = state.snapshot();
    let turn = snap.dungeon.as_ref().map_or(0, |d| d.turn);
    assert!(
        turn >= *prev_turn,
        "turn decreased: {turn} < {}",
        *prev_turn
    );
    *prev_turn = turn;

    let bag = state.bag();
    let non_empty_slots = bag.slots.iter().filter(|i| i.id != 0).count();
    assert!(
        non_empty_slots <= BAG_SLOTS,
        "bag exceeds capacity: {non_empty_slots}"
    );
    assert!(
        (0..=MONEY_CAP).contains(&bag.money),
        "money out of range: {}",
        bag.money
    );

    if let Some(d) = state.dungeon() {
        let mut occupied: Vec<(i16, i16)> = Vec::new();
        for m in d.team().iter().chain(d.wild().iter()) {
            assert!(
                (0..=m.info.max_hp).contains(&m.info.hp),
                "monster hp {} out of [0, {}]",
                m.info.hp,
                m.info.max_hp
            );
            if m.info.hp > 0 {
                let (x, y) = m.pos;
                assert!(
                    x >= 0 && y >= 0 && (x as usize) < WIDTH && (y as usize) < HEIGHT,
                    "living monster out of bounds at ({x}, {y})"
                );
                let tile = d
                    .floor()
                    .tile(i32::from(x), i32::from(y))
                    .expect("in bounds");
                assert_eq!(
                    tile.terrain & TERRAIN_IMPASSABLE_WALL,
                    0,
                    "living monster on impassable wall at ({x}, {y})"
                );
                assert_ne!(
                    tile.terrain & TERRAIN_TYPE_MASK,
                    0,
                    "living monster inside wall at ({x}, {y})"
                );
                assert!(
                    !occupied.contains(&(x, y)),
                    "two living monsters occupy ({x}, {y})"
                );
                occupied.push((x, y));
            }
        }
    }
}

fn bfs_reachable(floor: &Floor, start: (i16, i16), goal: (i16, i16)) -> bool {
    if start == goal {
        return true;
    }
    let Some(start_tile) = floor.tile(i32::from(start.0), i32::from(start.1)) else {
        return false;
    };
    if start_tile.terrain & TERRAIN_TYPE_MASK == 0 {
        return false;
    }
    let mut visited = vec![false; WIDTH * HEIGHT];
    let mut queue = VecDeque::new();
    let idx = |x: i16, y: i16| y as usize * WIDTH + x as usize;
    visited[idx(start.0, start.1)] = true;
    queue.push_back(start);

    while let Some((x, y)) = queue.pop_front() {
        for dir in ALL_DIRS {
            let (dx, dy) = dir.delta();
            let nx = x + dx as i16;
            let ny = y + dy as i16;
            if nx < 0 || ny < 0 || nx as usize >= WIDTH || ny as usize >= HEIGHT {
                continue;
            }
            let ni = idx(nx, ny);
            if visited[ni] {
                continue;
            }
            let tile = floor.tile(i32::from(nx), i32::from(ny)).unwrap();
            if tile.terrain & TERRAIN_IMPASSABLE_WALL != 0 || tile.terrain & TERRAIN_TYPE_MASK == 0
            {
                continue;
            }
            if (nx, ny) == goal {
                return true;
            }
            visited[ni] = true;
            queue.push_back((nx, ny));
        }
    }
    false
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn determinism_same_seed_and_commands_give_equal_snapshots(
        seed in any::<u32>(),
        cmds in prop::collection::vec(arb_command(), 0..40),
    ) {
        let mut a = seeded_dungeon_state(seed);
        let mut b = seeded_dungeon_state(seed);
        assert_eq!(a.snapshot(), b.snapshot());
        for cmd in cmds {
            a.step(cmd);
            b.step(cmd);
            prop_assert_eq!(a.snapshot(), b.snapshot());
            prop_assert_eq!(a.resume(), b.resume());
        }
    }

    #[test]
    fn snapshot_restore_roundtrips_for_reachable_states(
        seed in any::<u32>(),
        in_dungeon in any::<bool>(),
        prefix in prop::collection::vec(arb_command(), 0..25),
        suffix in prop::collection::vec(arb_command(), 0..15),
    ) {
        let mut state = if in_dungeon {
            seeded_dungeon_state(seed)
        } else {
            GameState::new(seed)
        };
        for cmd in &prefix {
            state.step(*cmd);
        }
        let snap = state.snapshot();
        let res = state.resume();
        let mut restored = GameState::restore_with(&snap, &res).expect("restore_with");
        prop_assert_eq!(restored.snapshot(), snap);
        prop_assert_eq!(restored.resume(), res);
        for cmd in &suffix {
            state.step(*cmd);
            restored.step(*cmd);
            prop_assert_eq!(state.snapshot(), restored.snapshot());
        }
    }

    #[test]
    fn no_panic_and_invariants_hold_for_any_commands(
        seed in any::<u32>(),
        in_dungeon in any::<bool>(),
        cmds in prop::collection::vec(arb_command(), 0..60),
    ) {
        let mut state = if in_dungeon {
            seeded_dungeon_state(seed)
        } else {
            GameState::new(seed)
        };
        let mut prev_turn = state.snapshot().dungeon.as_ref().map_or(0, |d| d.turn);
        assert_sim_invariants(&state, &mut prev_turn);
        for cmd in cmds {
            state.step(cmd);
            assert_sim_invariants(&state, &mut prev_turn);
        }
    }

    #[test]
    fn floor_generation_never_panics_and_stairs_are_reachable(
        seed in any::<u32>(),
        layout in 0u8..=11,
        room_density in 2i8..=12,
        walk_len in 0u8..=10,
        extra_halls in 0u8..=10,
        tileset_type2 in any::<bool>(),
    ) {
        let props = FloorProperties {
            layout,
            room_density,
            byte_05: walk_len,
            byte_06: 4,
            byte_07: 1,
            byte_08: 1,
            byte_09: 0,
            byte_0b: 0,
            byte_0c: 0,
            byte_0d: 0,
            byte_0f: 3,
            byte_10: 2,
            byte_13: extra_halls,
            byte_14: 0,
            byte_15: 0,
            itemless_chance: 0,
        };
        let mut floor = Floor::new();
        let mut rng = DungeonRng::new(seed);
        let mut g = GenState::default();
        let mut steps = PortedSteps::default();
        generate_floor(&props, tileset_type2, &mut floor, &mut rng, &mut g, &mut steps, false)
            .expect("generate_floor");

        if let Some(stairs) = floor.stairs {
            let spawn = if g.stairs_b != UNSET {
                g.stairs_b
            } else {
                // Find any floor tile when stairs_b was not set by a special layout.
                (0..HEIGHT as i16)
                    .flat_map(|y| (0..WIDTH as i16).map(move |x| (x, y)))
                    .find(|&(x, y)| {
                        floor
                            .tile(i32::from(x), i32::from(y))
                            .is_some_and(|t| t.terrain & TERRAIN_TYPE_MASK == TERRAIN_FLOOR)
                    })
                    .expect("at least one floor tile")
            };
            prop_assert!(
                bfs_reachable(&floor, spawn, stairs),
                "stairs {:?} unreachable from {:?} (seed={seed}, layout={layout})",
                stairs,
                spawn
            );
        }
    }
}
