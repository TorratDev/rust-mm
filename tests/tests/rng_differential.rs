//! Differential and statistical distribution checks for `rescue-sim` randomness (#82).

use rescue_data::combat::CombatTables;
use rescue_data::dungeon::parse_mapparam;
use rescue_data::item::parse_items;
use rescue_data::moves::parse_moves;
use rescue_data::species::parse_species;
use rescue_formats::archive::Archive;
use rescue_nds::binary::{binary_bytes, overlay_data, read_overlay_tables};
use rescue_nds::blz;
use rescue_nds::fs::Filesystem;
use rescue_nds::header::Header;
use rescue_sim::combat::{Rolls, damage};
use rescue_sim::floor::{Floor, TERRAIN_FLOOR, TERRAIN_TYPE_MASK};
use rescue_sim::floor_gen::{
    FloorProperties, GenState, PortedSteps, UNSET, generate_floor, properties_for,
};
use rescue_sim::items::{ItemTables, PickerRow, pick_floor_item};
use rescue_sim::rng::{DungeonPreseed, DungeonRng, GlobalRng, OtherRng, lcg_step};
use rescue_sim::state::{EntityInfo, MoveSlot};

/// Pearson chi-square statistic: sum((O_i - E_i)^2 / E_i).
fn chi_square(observed: &[u64], expected: &[f64]) -> f64 {
    assert_eq!(observed.len(), expected.len());
    observed
        .iter()
        .zip(expected.iter())
        .map(|(&o, &e)| {
            assert!(e > 0.0, "expected count must be positive");
            let diff = (o as f64) - e;
            (diff * diff) / e
        })
        .sum()
}

#[test]
fn lcg_and_three_generators_match_documented_vectors() {
    // Shared LCG step: s * 0x5D58_8B65 + 1.
    assert_eq!(lcg_step(0), 1);
    assert_eq!(lcg_step(1), 0x5D58_8B66);

    // GlobalRng boot seed from 6 zero bytes is 54021 (docs/re/rng.md).
    let mut global = GlobalRng::from_seed_bytes([0; 6]);
    assert_eq!(global.state(), 54_021);
    let _ = global.next_u32();
    assert_ne!(global.state(), 54_021);

    // DungeonPreseed forces odd and masks to 24 bits.
    let mut preseed = DungeonPreseed::new(0x1234_5678);
    assert_eq!(preseed.state(), 0x0034_5679);
    let floor_seed = preseed.next_floor_seed();
    assert_eq!(floor_seed & 1, 1);
    assert!(floor_seed <= 0x00FF_FFFF);

    // DungeonRng forces odd and is deterministic from the same seed.
    let mut a = DungeonRng::new(floor_seed);
    let mut b = DungeonRng::new(floor_seed);
    for _ in 0..32 {
        assert_eq!(a.int(100), b.int(100));
        assert_eq!(a.state(), b.state());
    }

    // OtherRng starts at 0x348C and steps with state * 109 + 1021.
    let mut other = OtherRng::new();
    assert_eq!(other.state(), OtherRng::INITIAL_STATE);
    let v = other.next_u16();
    assert_eq!(
        v,
        OtherRng::INITIAL_STATE
            .wrapping_mul(OtherRng::MULTIPLIER)
            .wrapping_add(OtherRng::INCREMENT)
    );
}

#[test]
fn seeded_floor_generation_is_bit_exact() {
    let props = FloorProperties {
        layout: 0,
        room_density: 6,
        byte_05: 4,
        byte_06: 4,
        byte_07: 1,
        byte_08: 1,
        byte_0f: 4,
        byte_10: 3,
        byte_13: 2,
        ..FloorProperties::default()
    };

    for seed in [0x0001_0001, 0x00AB_CDEF, 0x00FF_FFFF] {
        let mut f1 = Floor::new();
        let mut g1 = GenState::default();
        let mut r1 = DungeonRng::new(seed);
        generate_floor(
            &props,
            false,
            &mut f1,
            &mut r1,
            &mut g1,
            &mut PortedSteps::default(),
            false,
        )
        .unwrap();

        let mut f2 = Floor::new();
        let mut g2 = GenState::default();
        let mut r2 = DungeonRng::new(seed);
        generate_floor(
            &props,
            false,
            &mut f2,
            &mut r2,
            &mut g2,
            &mut PortedSteps::default(),
            false,
        )
        .unwrap();

        assert_eq!(f1, f2);
        assert_eq!(r1.state(), r2.state());
        assert_eq!(g1.stairs_a, g2.stairs_a);
    }
}

#[test]
fn uniform_rng_buckets_pass_chi_square() {
    // 10 buckets, df = 9, alpha = 0.001 critical value = 27.877.
    const N: u64 = 10_000;
    const K: usize = 10;
    const CRIT_DF9_ALPHA_001: f64 = 27.877;

    let mut rng = DungeonRng::new(0x1357_9BDF);
    let mut observed = [0u64; K];
    for _ in 0..N {
        let bucket = rng.int(K as i32) as usize;
        observed[bucket] += 1;
    }
    let expected = [N as f64 / K as f64; K];
    let stat = chi_square(&observed, &expected);
    assert!(
        stat < CRIT_DF9_ALPHA_001,
        "uniform DungeonRng::int(10) chi-square {stat:.3} >= {CRIT_DF9_ALPHA_001} (observed={observed:?})"
    );
}

#[test]
fn damage_variance_roll_buckets_pass_chi_square() {
    // `CalcDamage` draws `DungeonRng::int(0x4000)` and scales `(0xE000 + roll) / 0x10000`.
    // Binning into 8 equal sub-intervals of [0, 0x4000) gives df = 7, alpha = 0.001 crit = 24.322.
    const N: u64 = 8_000;
    const K: usize = 8;
    const CRIT_DF7_ALPHA_001: f64 = 24.322;

    let mut rng = DungeonRng::new(0x2468_ACE1);
    let mut observed = [0u64; K];
    for _ in 0..N {
        let roll = rng.int(0x4000);
        let bucket = ((roll * K as i32) / 0x4000) as usize;
        observed[bucket] += 1;
    }
    let expected = [N as f64 / K as f64; K];
    let stat = chi_square(&observed, &expected);
    assert!(
        stat < CRIT_DF7_ALPHA_001,
        "damage variance chi-square {stat:.3} >= {CRIT_DF7_ALPHA_001} (observed={observed:?})"
    );
}

#[test]
fn weighted_item_selection_passes_chi_square() {
    // Cumulative weights in category 1 out of 0x2710 (10_000):
    // Item 1: 5000 (50%), Item 2: 3000 (30%), Item 3: 2000 (20%).
    // `pick_floor_item` checks `roll <= w` for `roll in 0..10_000`, so thresholds are
    // 4999 (0..=4999 -> 5000), 7999 (5000..=7999 -> 3000), 9999 (8000..=9999 -> 2000).
    // df = 2, alpha = 0.001 critical value = 13.816.
    const N: u64 = 6_000;
    const CRIT_DF2_ALPHA_001: f64 = 13.816;

    let mut tables = ItemTables::new();
    tables.categories = vec![1; 4];
    let mut categories = vec![0u16; 12];
    categories[1] = 9_999;
    let mut items = vec![0u16; 240];
    items[1] = 4_999;
    items[2] = 7_999;
    items[3] = 9_999;
    tables.rows.push(PickerRow { categories, items });

    let mut rng = DungeonRng::new(0x00FE_DCBA);
    let mut observed = [0u64; 3];
    for _ in 0..N {
        let id = pick_floor_item(&tables, 0, &mut rng);
        match id {
            1 => observed[0] += 1,
            2 => observed[1] += 1,
            3 => observed[2] += 1,
            other => panic!("unexpected item id {other}"),
        }
    }
    let expected = [N as f64 * 0.5, N as f64 * 0.3, N as f64 * 0.2];
    let stat = chi_square(&observed, &expected);
    assert!(
        stat < CRIT_DF2_ALPHA_001,
        "weighted item chi-square {stat:.3} >= {CRIT_DF2_ALPHA_001} (observed={observed:?})"
    );
}

rescue_tests::rom_test! {
    fn rom_seeded_floor_item_and_combat_are_deterministic(rom) {
        let bytes = rom.read();
        let header = Header::parse(&bytes).unwrap();
        let fs = Filesystem::parse(&bytes, &header).unwrap();
        let sys = fs.data(&bytes, fs.get("system.sbin").unwrap().id).unwrap();
        let sys_arc = Archive::parse(sys).unwrap();
        let dun = fs.data(&bytes, fs.get("dungeon.sbin").unwrap().id).unwrap();
        let dun_arc = Archive::parse(dun).unwrap();

        // 1. Seeded floor generation from real Tiny Woods F1 properties.
        let items = parse_items(sys_arc.get(sys, "itempara").unwrap()).unwrap();
        assert!(!items.is_empty());
        let map_bytes = dun_arc.get(dun, "mapparam").unwrap();
        let map = parse_mapparam(map_bytes, items.len()).unwrap();
        let props = properties_for(&map, 0, 1).unwrap();
        let mut floor = Floor::new();
        let mut rng = DungeonRng::new(0x0012_3457);
        let mut g = GenState::default();
        generate_floor(&props, false, &mut floor, &mut rng, &mut g, &mut PortedSteps::default(), false)
            .unwrap();
        let floor_tiles = (0..32)
            .flat_map(|y| (0..56).map(move |x| (x, y)))
            .filter(|&(x, y)| floor.tile(x, y).unwrap().terrain & TERRAIN_TYPE_MASK == TERRAIN_FLOOR)
            .count();
        assert!(floor_tiles > 0);
        assert_ne!(g.stairs_a, UNSET);

        // 2. Real combat tables & Tackle (0x9A) damage roll.
        let (arm9_overlays, _) = read_overlay_tables(&bytes, &header).unwrap();
        let ov1_entry = arm9_overlays.iter().find(|o| o.id == 1).unwrap();
        let ov1 = overlay_data(&bytes, &fs, ov1_entry).unwrap();
        let arm9 = blz::decompress(binary_bytes(&bytes, &header.arm9).unwrap()).unwrap();
        let tables = CombatTables::load(&ov1, &arm9).unwrap();
        let moves = parse_moves(sys_arc.get(sys, "wazapara").unwrap()).unwrap();
        let species = parse_species(sys_arc.get(sys, "monspara").unwrap()).unwrap();

        let mut attacker = EntityInfo {
            species: 1,
            apparent_species: 1,
            not_team_member: false,
            is_team_leader: true,
            level: 5,
            iq: 0,
            hp: 30,
            max_hp: 30,
            attack: [10, 10],
            defence: [5, 5],
            offensive_stages: [10, 10],
            defensive_stages: [10, 10],
            accuracy_stage: 10,
            evasion_stage: 10,
            types: [1, 0],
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
        };
        attacker.apply_species(&species[1]);
        let target = attacker.clone();
        let rolls = Rolls {
            boost: 50,
            crit: 99,
            variance: 0x2000,
        };
        let d1 = damage(&tables, &moves.moves[0x9A], &attacker, &target, rolls);
        let d2 = damage(&tables, &moves.moves[0x9A], &attacker, &target, rolls);
        assert_eq!(d1, d2);
        assert!(d1.value > 0);
    }
}
