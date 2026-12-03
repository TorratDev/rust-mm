//! Fuzz target for `rescue-sim`: arbitrary command streams must never panic and must
//! preserve core invariants (#84).

#![no_main]

use libfuzzer_sys::fuzz_target;
use rescue_sim::command::{Command, Direction, MenuAction};
use rescue_sim::floor::{
    Floor, HEIGHT, TERRAIN_FLOOR, TERRAIN_IMPASSABLE_WALL, TERRAIN_TYPE_MASK, WIDTH,
};
use rescue_sim::items::{BAG_SLOTS, MONEY_CAP, SwapSource};
use rescue_sim::state::{EntityInfo, GameState, Monster, MoveSlot};

const DIRS: [Direction; 8] = [
    Direction::Down,
    Direction::DownRight,
    Direction::Right,
    Direction::UpRight,
    Direction::Up,
    Direction::UpLeft,
    Direction::Left,
    Direction::DownLeft,
];

fn decode_command(tag: u8, arg: u8) -> Command {
    let dir = DIRS[usize::from(arg) % 8];
    match tag % 9 {
        0 => Command::Move(dir),
        1 => Command::Run(dir),
        2 => Command::Attack(dir),
        3 => Command::UseMove {
            slot: arg % 6,
            direction: Some(dir),
        },
        4 => Command::UseItem { slot: arg % 25 },
        5 => Command::Drop { slot: arg % 25 },
        6 => Command::Swap(if arg & 1 == 0 {
            SwapSource::Held
        } else {
            SwapSource::Bag((arg >> 1) % 25)
        }),
        7 => Command::Wait,
        _ => Command::Menu(match arg % 6 {
            0 => MenuAction::Up,
            1 => MenuAction::Down,
            2 => MenuAction::Left,
            3 => MenuAction::Right,
            4 => MenuAction::Confirm,
            _ => MenuAction::Cancel,
        }),
    }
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

fn check_invariants(state: &GameState, prev_turn: &mut u32) {
    let snap = state.snapshot();
    let turn = snap.dungeon.as_ref().map_or(0, |d| d.turn);
    assert!(turn >= *prev_turn);
    *prev_turn = turn;

    let bag = state.bag();
    assert!(bag.slots.iter().filter(|i| i.id != 0).count() <= BAG_SLOTS);
    assert!((0..=MONEY_CAP).contains(&bag.money));

    if let Some(d) = state.dungeon() {
        let mut occupied = Vec::new();
        for m in d.team().iter().chain(d.wild().iter()) {
            assert!((0..=m.info.max_hp).contains(&m.info.hp));
            if m.info.hp > 0 {
                let (x, y) = m.pos;
                assert!(x >= 0 && y >= 0 && (x as usize) < WIDTH && (y as usize) < HEIGHT);
                let tile = d.floor().tile(i32::from(x), i32::from(y)).unwrap();
                assert_eq!(tile.terrain & TERRAIN_IMPASSABLE_WALL, 0);
                assert_ne!(tile.terrain & TERRAIN_TYPE_MASK, 0);
                assert!(!occupied.contains(&(x, y)));
                occupied.push((x, y));
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.len() < 5 {
        return;
    }
    let seed = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    let in_dungeon = data[4] & 1 == 1;
    let mut state = if in_dungeon {
        let leader = Monster {
            pos: (10, 10),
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
        };
        GameState::in_dungeon(seed, open_floor(), vec![leader], 0).unwrap()
    } else {
        GameState::new(seed)
    };

    let mut prev_turn = state.snapshot().dungeon.as_ref().map_or(0, |d| d.turn);
    for pair in data[5..].chunks_exact(2) {
        let cmd = decode_command(pair[0], pair[1]);
        state.step(cmd);
        check_invariants(&state, &mut prev_turn);
    }

    let snap = state.snapshot();
    let res = state.resume();
    let restored = GameState::restore_with(&snap, &res).expect("restore_with");
    assert_eq!(restored.snapshot(), snap);
});
