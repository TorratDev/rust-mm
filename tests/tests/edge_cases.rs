//! Save/load cycles, unusual inputs, and edge-case tests (#84).

use rescue_sim::command::{Blocked, Command, Direction, MenuAction, Outcome};
use rescue_sim::floor::{Floor, HEIGHT, TERRAIN_FLOOR, WIDTH};
use rescue_sim::items::{BAG_SLOTS, FLOOR_ITEM_SLOTS, FloorItem, Item, POKE, SwapSource};
use rescue_sim::state::{EntityInfo, GameState, Monster, MoveSlot};
use rescue_sim::status::{BURN, SLEEP};

fn open_floor() -> Floor {
    let mut floor = Floor::new();
    for y in 1..(HEIGHT as i32 - 1) {
        for x in 1..(WIDTH as i32 - 1) {
            floor.tile_mut(x, y).unwrap().terrain = TERRAIN_FLOOR;
        }
    }
    floor
}

fn make_monster(pos: (i16, i16), species: u16, is_leader: bool, hp: i16) -> Monster {
    Monster {
        pos,
        visible: true,
        info: EntityInfo {
            species,
            apparent_species: species,
            not_team_member: !is_leader,
            is_team_leader: is_leader,
            level: 10,
            iq: 0,
            hp,
            max_hp: hp.max(1),
            attack: [14, 14],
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

fn save_load_roundtrip(state: &GameState) -> GameState {
    let bytes = rescue_save::write_run(state);
    rescue_save::load(&bytes).expect("save_load_roundtrip")
}

#[test]
fn save_load_at_arbitrary_points_preserves_state_and_future_steps() {
    // Out-of-dungeon state roundtrip.
    let no_dungeon = GameState::new(0xDEAD_BEEF);
    let loaded_no_dungeon = save_load_roundtrip(&no_dungeon);
    assert_eq!(no_dungeon.snapshot(), loaded_no_dungeon.snapshot());
    assert_eq!(no_dungeon.resume(), loaded_no_dungeon.resume());

    // Mid-dungeon roundtrip at every turn of a varied sequence.
    let floor = open_floor();
    let mut leader = make_monster((10, 10), 1, true, 50);
    leader.info.status.burn_class = BURN;
    leader.info.status.burn_turns = 4;

    let mut enemy = make_monster((12, 10), 3, false, 25);
    enemy.info.status.sleep = SLEEP;
    enemy.info.status.sleep_turns = 3;

    let mut state = GameState::in_dungeon(0x1234_5678, floor, vec![leader], 1)
        .unwrap()
        .with_floors(vec![[0u8; 0x1C]; 3]);
    let mut snap = state.snapshot();
    snap.dungeon.as_mut().unwrap().wild.push(enemy);
    state = GameState::restore(&snap).unwrap();
    let mut res = state.resume();
    if let Some(dr) = res.dungeon.as_mut() {
        dr.floor_items = vec![None; FLOOR_ITEM_SLOTS];
        dr.floor_items[0] = Some(FloorItem {
            pos: (11, 10),
            item: Item::new(POKE, 5),
        });
        dr.num_items = 1;
    }
    res.items.tables.money_values = vec![100; 10];
    state = GameState::restore_with(&snap, &res).unwrap();

    let commands = [
        Command::Move(Direction::Right),
        Command::Wait,
        Command::Menu(MenuAction::Confirm),
        Command::Drop { slot: 0 },
        Command::Run(Direction::Down),
        Command::Attack(Direction::Left),
        Command::Wait,
    ];

    for (i, cmd) in commands.iter().enumerate() {
        let reloaded = save_load_roundtrip(&state);
        assert_eq!(
            state.snapshot(),
            reloaded.snapshot(),
            "snapshot mismatch before step {i}"
        );
        assert_eq!(
            state.resume(),
            reloaded.resume(),
            "resume mismatch before step {i}"
        );

        let out_orig = state.step(*cmd);
        let mut cloned = reloaded;
        let out_loaded = cloned.step(*cmd);
        assert_eq!(out_orig, out_loaded, "outcome mismatch at step {i}");
        assert_eq!(
            state.snapshot(),
            cloned.snapshot(),
            "post-step snapshot mismatch at step {i}"
        );
    }
}

#[test]
fn rapid_menu_spam_and_invalid_commands_do_not_panic_or_corrupt() {
    let mut no_dungeon = GameState::new(7);
    assert_eq!(
        no_dungeon.step(Command::Move(Direction::Down)),
        Outcome::Blocked(Blocked::NoDungeon)
    );
    assert_eq!(
        no_dungeon.step(Command::UseItem { slot: 255 }),
        Outcome::Blocked(Blocked::NoDungeon)
    );
    assert_eq!(
        no_dungeon.step(Command::Drop { slot: 99 }),
        Outcome::Blocked(Blocked::NoDungeon)
    );

    let floor = open_floor();
    let leader = make_monster((5, 5), 1, true, 30);
    let mut state = GameState::in_dungeon(7, floor, vec![leader], 0).unwrap();
    let before = state.snapshot();

    // Menu spam does not advance turn or corrupt position.
    for action in [
        MenuAction::Up,
        MenuAction::Down,
        MenuAction::Left,
        MenuAction::Right,
        MenuAction::Confirm,
        MenuAction::Cancel,
    ] {
        let _ = state.step(Command::Menu(action));
    }
    assert_eq!(
        state.snapshot().dungeon.unwrap().turn,
        before.dungeon.unwrap().turn
    );

    // Out-of-range move, item, drop, and swap slots.
    let _ = state.step(Command::UseMove {
        slot: 250,
        direction: Some(Direction::UpLeft),
    });
    let _ = state.step(Command::UseItem { slot: 250 });
    let _ = state.step(Command::Drop { slot: 250 });
    let _ = state.step(Command::Swap(SwapSource::Bag(250)));
    let _ = state.step(Command::Swap(SwapSource::Held));
}

#[test]
fn full_inventory_handles_pickup_swap_and_drop() {
    let floor = open_floor();
    let leader = make_monster((5, 5), 1, true, 30);
    let mut state = GameState::in_dungeon(42, floor, vec![leader], 0).unwrap();

    for i in 0..BAG_SLOTS {
        assert!(state.bag_mut().add(Item::new(0x41 + (i as u8 % 5), 1)));
    }
    // 21st distinct item does not fit.
    assert!(!state.bag_mut().add(Item::new(0x50, 1)));

    let snap = state.snapshot();
    let mut res = state.resume();
    if let Some(dr) = res.dungeon.as_mut() {
        dr.floor_items = vec![None; FLOOR_ITEM_SLOTS];
        dr.floor_items[0] = Some(FloorItem {
            pos: (6, 5),
            item: Item::new(0x51, 1),
        });
        dr.num_items = 1;
    }
    state = GameState::restore_with(&snap, &res).unwrap();

    // Walking onto the item with a full bag must not exceed BAG_SLOTS.
    state.step(Command::Move(Direction::Right));
    let non_empty = state.bag().slots.iter().filter(|i| i.id != 0).count();
    assert_eq!(non_empty, BAG_SLOTS);

    // Swapping with a bag slot and dropping keeps bag within capacity.
    state.step(Command::Swap(SwapSource::Bag(0)));
    state.step(Command::Drop { slot: 0 });
    let non_empty_after = state.bag().slots.iter().filter(|i| i.id != 0).count();
    assert!(non_empty_after <= BAG_SLOTS);
}

#[test]
fn edge_of_map_movement_and_attacks_stay_in_bounds() {
    let floor = open_floor();
    // (1, 1) is the top-left walkable corner inside the impassable border ring.
    let leader = make_monster((1, 1), 1, true, 30);
    let mut state = GameState::in_dungeon(99, floor, vec![leader], 0).unwrap();

    for dir in [Direction::Up, Direction::Left, Direction::UpLeft] {
        let out = state.step(Command::Move(dir));
        assert_eq!(out, Outcome::Blocked(Blocked::Wall));
        let pos = state.dungeon().unwrap().team()[0].pos;
        assert_eq!(pos, (1, 1));
        let _ = state.step(Command::Run(dir));
        let _ = state.step(Command::Attack(dir));
    }

    // Bottom-right corner (WIDTH-2, HEIGHT-2).
    let mut snap = state.snapshot();
    snap.dungeon.as_mut().unwrap().team[0].pos = (WIDTH as i16 - 2, HEIGHT as i16 - 2);
    let mut state = GameState::restore(&snap).unwrap();
    for dir in [Direction::Down, Direction::Right, Direction::DownRight] {
        let out = state.step(Command::Move(dir));
        assert_eq!(out, Outcome::Blocked(Blocked::Wall));
        let pos = state.dungeon().unwrap().team()[0].pos;
        assert_eq!(pos, (WIDTH as i16 - 2, HEIGHT as i16 - 2));
    }
}

#[test]
fn monster_house_crowded_room_steps_without_overlap_or_panic() {
    let floor = open_floor();
    let leader = make_monster((10, 10), 1, true, 120);
    let mut state = GameState::in_dungeon(0xCAFE, floor, vec![leader], 0).unwrap();
    let mut snap = state.snapshot();
    {
        let d = snap.dungeon.as_mut().unwrap();
        d.monster_house_room = 0;
        for i in 0..16 {
            let x = 11 + (i % 4) as i16;
            let y = 9 + (i / 4) as i16;
            d.wild.push(make_monster((x, y), 3, false, 20));
        }
    }
    state = GameState::restore(&snap).unwrap();

    for i in 0..20 {
        let cmd = match i % 4 {
            0 => Command::Attack(Direction::Right),
            1 => Command::Wait,
            2 => Command::Move(Direction::Left),
            _ => Command::Attack(Direction::DownRight),
        };
        state.step(cmd);
        let d = state.dungeon().unwrap();
        let mut seen = Vec::new();
        for m in d.team().iter().chain(d.wild().iter()) {
            if m.info.hp > 0 {
                assert!(
                    !seen.contains(&m.pos),
                    "overlapping monsters at {:?} on step {i}",
                    m.pos
                );
                seen.push(m.pos);
            }
        }
    }
}

#[test]
fn simultaneous_defeat_does_not_panic_and_keeps_valid_state() {
    let floor = open_floor();
    // Both leader and wild enemy at 1 HP with Burn so both can faint on the same turn tick.
    let mut leader = make_monster((10, 10), 1, true, 1);
    leader.info.max_hp = 30;
    leader.info.status.burn_class = BURN;
    leader.info.status.burn_turns = 5;

    let mut enemy = make_monster((11, 10), 3, false, 1);
    enemy.info.max_hp = 30;
    enemy.info.status.burn_class = BURN;
    enemy.info.status.burn_turns = 5;

    let state = GameState::in_dungeon(0xBEEF, floor, vec![leader], 0).unwrap();
    let mut snap = state.snapshot();
    snap.dungeon.as_mut().unwrap().wild.push(enemy);
    let mut state = GameState::restore(&snap).unwrap();

    let _ = state.step(Command::Wait);
    let _ = state.step(Command::Wait);
    if let Some(d) = state.dungeon() {
        for m in d.team().iter().chain(d.wild().iter()) {
            assert!((0..=m.info.max_hp).contains(&m.info.hp));
        }
    }
    let reloaded = save_load_roundtrip(&state);
    assert_eq!(state.snapshot(), reloaded.snapshot());
}
