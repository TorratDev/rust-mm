//! Slice 8 closing integration check (#533):
//! opening story -> first dungeon (bag gate off) -> clear -> town ground mode ->
//! Pelipper job board -> dungeon mission target rescue -> reward & rank -> defeat penalty -> save v5.

use std::collections::BTreeMap;

use rescue_formats::script::ScriptCommand;
use rescue_sim::command::{Command, Direction, Outcome};
use rescue_sim::floor::{Floor, HEIGHT, TERRAIN_FLOOR, TERRAIN_STAIRS, WIDTH};
use rescue_sim::items::Item;
use rescue_sim::missions::{MailType, MissionType, rescue_team_rank};
use rescue_sim::rng::GlobalRng;
use rescue_sim::script::ground::{
    ANIM_IDLE, Aabb, CELL_COUNTER, CELL_WALL, FLAG_BUMP_SCRIPT, FLAG_COLLIDE_EVENTS,
    FLAG_COLLIDE_LIVES, FLAG_COLLIDE_OBJECTS, FLAG_COLLIDE_WALL, FLAG_PLAYER_CONTROLLED,
    FLAG_STEP_ON, FLAG_TALK_TARGET, FLAG_TURN_ON_TALK, GroundAction, GroundEvent, GroundInput,
    GroundLife, GroundWorld, SUBPIXEL_SHIFT,
};
use rescue_sim::script::vars::{
    ComputedVars, VAR_DUNGEON_CLEAR_LIST, VAR_EVENT_S08E01, VAR_GROUND_MAP, VAR_SCENARIO_MAIN,
};
use rescue_sim::script::vm::{
    ContextKind, ScriptEvent, ScriptId, ScriptLibrary, ScriptProgram, ScriptVm,
};
use rescue_sim::state::{EntityInfo, GameState, Monster, MoveSlot};
use rescue_sim::status::Status;
use rescue_sim::story::{DungeonResult, StartMode, StoryState};

fn cmd(opcode: u8, arg: u8, param: i16, a: i32, b: i32) -> ScriptCommand {
    ScriptCommand {
        opcode,
        arg,
        param,
        a,
        b,
        words: [0; 3],
    }
}

fn open_floor() -> Floor {
    let mut floor = Floor::new();
    for y in 1..HEIGHT - 1 {
        for x in 1..WIDTH - 1 {
            if let Some(t) = floor.tile_mut(x as i32, y as i32) {
                t.terrain = TERRAIN_FLOOR;
            }
        }
    }
    if let Some(t) = floor.tile_mut(10, 10) {
        t.terrain |= TERRAIN_STAIRS;
    }
    floor.stairs = Some((10, 10));
    floor
}

fn leader(pos: (i16, i16)) -> Monster {
    Monster {
        pos,
        visible: true,
        info: EntityInfo {
            species: 25,
            apparent_species: 25,
            not_team_member: false,
            is_team_leader: true,
            level: 5,
            iq: 0,
            hp: 50,
            max_hp: 50,
            attack: [12, 12],
            defence: [8, 8],
            offensive_stages: [10, 10],
            defensive_stages: [10, 10],
            accuracy_stage: 10,
            evasion_stage: 10,
            types: [4, 0],
            abilities: [0, 0],
            moves: [MoveSlot::default(); 4],
            speed_up: [0; 5],
            speed_down: [0; 5],
            direction: 0,
            belly: 100_000,
            belly_empty: false,
            regen_acc: 0,
            regen_speed: 0,
            exp: 0,
            exp_gained: 0,
            status: Status::default(),
            iq_skills: 0,
            bide_move_slot: 0,
            exposed: false,
        },
    }
}

#[test]
fn opening_story_first_dungeon_and_mission_loop() {
    // 1. New game -> opening cutscene -> SCENARIO_MAIN: (1,0) -> (2,0) -> (2,1) -> dungeon 0
    let mut story = StoryState::new_game();
    assert_eq!(story.vars.get_pair(VAR_SCENARIO_MAIN), (1, 0));

    let mut lib = ScriptLibrary::new();
    let mut opening_strings = BTreeMap::new();
    opening_strings.insert(1, "A voice echoes...".to_string());
    opening_strings.insert(3, "Partner: Let's head into Tiny Woods!".to_string());
    lib.insert(
        ScriptId::Loader(0),
        ScriptProgram::with_strings(
            vec![
                cmd(0xA9, 0, VAR_SCENARIO_MAIN as i16, 2, 0),
                cmd(0x37, 0, -1, 0, 0),
                cmd(0x2E, 0, 0, 1, 0),
                cmd(0x32, 0, 0, 0, 0),
                cmd(0x30, 0, 0, 0, 0),
                cmd(0xA9, 0, VAR_SCENARIO_MAIN as i16, 2, 1),
                cmd(0x02, 0, 0, 0, 0),
                cmd(0xEF, 0, 0, 0, 0),
            ],
            opening_strings,
        ),
    );
    lib.insert(
        ScriptId::Loader(1),
        ScriptProgram::new(vec![
            cmd(0xA9, 0, VAR_SCENARIO_MAIN as i16, 2, 2),
            cmd(0x08, 0, 0, 9, 0),
            cmd(0xEF, 0, 0, 0, 0),
        ]),
    );

    let mut vm = ScriptVm::new();
    vm.start_loader(0);
    let mut computed = ComputedVars::default();
    let mut rng = GlobalRng::from_state(0xBEEF);

    let mut saw_dungeon_entry = false;
    for _ in 0..10 {
        let events = vm.step_frame(&lib, &mut story.vars, &mut computed, &mut rng, true, 0);
        if events
            .iter()
            .any(|e| matches!(e, ScriptEvent::RequestDungeonEntry { dungeon: 0, .. }))
        {
            saw_dungeon_entry = true;
            break;
        }
    }
    assert!(saw_dungeon_entry);
    assert_eq!(story.vars.get_pair(VAR_SCENARIO_MAIN), (2, 1));
    assert!(!story.bag_enabled(), "bag gate is off in first dungeon");

    // 2. First dungeon entry & clear -> post-clear script sets SCENARIO_MAIN=(2,2), GROUND_MAP=9
    story.begin_dungeon_entry(0);
    let mut g1 = GameState::in_dungeon_with_floors(
        42,
        vec![Default::default(), Default::default()],
        open_floor(),
        vec![leader((9, 10))],
        0,
        &[],
    )
    .unwrap()
    .with_story(story);
    assert_eq!(g1.step(Command::Move(Direction::Right)), Outcome::Applied);
    assert_eq!(g1.step(Command::Wait), Outcome::DungeonCleared);

    let mut story = g1.story().clone();
    let mut post_bag = *g1.bag();
    let mode = story.apply_dungeon_result(0, DungeonResult::Clear, &mut post_bag, &mut rng);
    assert_eq!(mode, StartMode::DungeonClear);
    assert_eq!(
        story
            .vars
            .get_elem(VAR_DUNGEON_CLEAR_LIST, 0, &[0; 4], &computed),
        1
    );
    assert_eq!(
        story.vars.get_elem(VAR_EVENT_S08E01, 0, &[0; 4], &computed),
        1
    );

    vm.start_loader(1);
    vm.step_frame(&lib, &mut story.vars, &mut computed, &mut rng, false, 0);
    assert_eq!(story.vars.get_pair(VAR_SCENARIO_MAIN), (2, 2));
    assert_eq!(story.vars.get(VAR_GROUND_MAP, &[0; 4], &computed), 9);

    // 3. Town ground mode: walk (2px/frame), run (4px/frame), wall collision, counter talk, exit
    let mut world = GroundWorld::new(32, 32);
    let limit = Aabb::from_px(0, 0, 256, 256);
    world.lives.push(GroundLife {
        id: 1,
        species: 25,
        flags: FLAG_COLLIDE_WALL
            | FLAG_COLLIDE_LIVES
            | FLAG_COLLIDE_OBJECTS
            | FLAG_COLLIDE_EVENTS
            | FLAG_PLAYER_CONTROLLED,
        rect: Aabb::from_px(64, 64, 80, 80),
        facing: 2,
        anim_id: ANIM_IDLE,
        last_event: -1,
        map_limit: limit,
        script: None,
    });
    // Counter cell at (10, 8) = x=80..88, y=64..72; NPC at x=88..104, y=64..80
    world.grid.set_cell(10, 8, CELL_COUNTER);
    world.grid.set_cell(10, 9, CELL_COUNTER);
    world.lives.push(GroundLife {
        id: 2,
        species: 4,
        flags: FLAG_COLLIDE_LIVES | FLAG_TALK_TARGET | FLAG_TURN_ON_TALK,
        rect: Aabb::from_px(88, 64, 104, 80),
        facing: 0,
        anim_id: ANIM_IDLE,
        last_event: -1,
        map_limit: limit,
        script: Some(ScriptId::Loader(50)),
    });
    // Wall at cell x = 5 (40 px) and step-on exit at y = 100..116
    for cy in 0..32 {
        world.grid.set_cell(5, cy, CELL_WALL);
    }
    world.events.push(GroundEvent {
        id: 7,
        flags: FLAG_STEP_ON | FLAG_BUMP_SCRIPT,
        rect: Aabb::from_px(64, 100, 80, 116),
        script: Some(ScriptId::Loader(51)),
    });

    // Talk across counter -> triggers Loader(50) & turns NPC left (6)
    assert_eq!(
        world.step_player(GroundInput {
            talk_pressed: true,
            ..Default::default()
        }),
        GroundAction::TriggerScript {
            script: ScriptId::Loader(50),
            target_kind: ContextKind::Lives,
            target_id: 2,
        }
    );
    assert_eq!(world.lives[1].facing, 6);

    // Run left into wall at x=48 (cell 5 ends at 48 px)
    for _ in 0..10 {
        world.step_player(GroundInput {
            left: true,
            run: true,
            ..Default::default()
        });
    }
    assert_eq!(world.lives[0].rect.x1, 48 << SUBPIXEL_SHIFT);

    // Walk right back to x=64, then down onto exit event (fires once)
    for _ in 0..8 {
        world.step_player(GroundInput {
            right: true,
            ..Default::default()
        });
    }
    let mut exit_triggers = 0;
    for _ in 0..15 {
        if let GroundAction::TriggerScript {
            script: ScriptId::Loader(51),
            ..
        } = world.step_player(GroundInput {
            down: true,
            ..Default::default()
        }) {
            exit_triggers += 1;
        }
    }
    assert_eq!(exit_triggers, 1);

    // 4. Advance story past stage 2 -> bag gate enables
    story.vars.set_scenario(VAR_SCENARIO_MAIN, 3, 0);
    assert!(story.bag_enabled());

    // 5. Mission loop: Pelipper board -> accept -> take -> dungeon target spawn -> rescue -> clear -> reward + rank
    story.jobs.generate_pelipper_jobs(
        &mut rng,
        &[(0, 3)],
        &[10, 16, 25],
        &[1, 2, 70],
        story.rescue_rank(),
    );
    // Normalize slot 0 to a RescueClient job on dungeon 0 floor 1 for deterministic floor 1 test
    story.jobs.board[0].mission_type = MissionType::RescueClient;
    story.jobs.board[0].dungeon_id = 0;
    story.jobs.board[0].floor = 1;
    story.jobs.board[0].reward_kind = 1;
    story.jobs.board[0].reward_item = 70;

    let acc_slot = story.jobs.accept_from_board(0, true).unwrap();
    story.jobs.take_job(acc_slot).unwrap();
    assert_eq!(story.jobs.accepted[acc_slot].mail_type, MailType::Taken);

    let mut mission_run = GameState::in_dungeon_with_floors(
        777,
        vec![Default::default(), Default::default()],
        open_floor(),
        vec![leader((5, 5))],
        0,
        &[],
    )
    .unwrap()
    .with_story(story);
    mission_run.story_mut().begin_dungeon_entry(0);
    mission_run.spawn_taken_mission_targets(0, 1);
    let target = mission_run.dungeon().unwrap().mission_targets()[0];
    assert_eq!(mission_run.dungeon().unwrap().wild().len(), 1);

    // Move leader adjacent to target and complete the rescue (`6 -> 8`)
    let mut snap = mission_run.snapshot();
    snap.dungeon.as_mut().unwrap().team[0].pos = (target.pos.0 - 1, target.pos.1);
    let mut mission_run = GameState::restore_with(&snap, &mission_run.resume()).unwrap();
    assert!(mission_run.rescue_adjacent_target(0, 1));
    assert_eq!(
        mission_run.story().jobs.accepted[acc_slot].mail_type,
        MailType::TargetDone
    );

    // Save v5 round-trip preserves story, job state, and rank
    let bytes = rescue_save::write_run(&mission_run);
    let mut reloaded = rescue_save::load(&bytes).unwrap();
    assert_eq!(reloaded.story(), mission_run.story());

    // Clear dungeon (`8 -> 9`) and claim reward (money, item 70, rank up from 45 -> >=50)
    let mut bag = *reloaded.bag();
    let story = reloaded.story_mut();
    story.rescue_rank_points = 45;
    let _ = story.apply_dungeon_result(0, DungeonResult::Clear, &mut bag, &mut rng);
    assert_eq!(
        story.jobs.accepted[acc_slot].mail_type,
        MailType::ReadyForReward
    );
    let claimed = story.jobs.claim_ready_rewards(
        &mut bag,
        &mut story.rescue_rank_points,
        &mut rng,
        &[1, 2],
        4,
    );
    assert_eq!(claimed.len(), 1);
    assert!(claimed[0].1);
    assert_eq!(rescue_team_rank(story.rescue_rank_points), 1);
    assert!(bag.money > 0);
    assert!(bag.slots.iter().any(|s| s.id == 70));

    // 6. Defeat penalty removes money and random items
    bag.add(Item::new(1, 1));
    let _ = story.apply_dungeon_result(0, DungeonResult::Defeat, &mut bag, &mut rng);
    assert_eq!(bag.money, 0);
}
