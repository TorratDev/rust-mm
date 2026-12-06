use super::grid::{Floor, Grid, GridMode, NO_ROOM, grid_bounds, open_tile};
use super::hallways::{create_hallways, ensure_connected_grid};
use super::spawns::SpawnState;
use super::standard::{assign_connections, assign_rooms, place_rooms};
use crate::rng::DungeonRng;

/// Dungeon RNG states measured on the retail ROM by
/// `verification/v7-trace/floor_stages.py` on the first floor of a new
/// game (small layout, 4-wide grid, room density 5), with the game's own
/// seed or a seed forced at `GenerateFloor`: the grid height and the state
/// at the entry of steps 3, 4 and 5 of the standard generator.
pub(super) struct Stages {
    pub(super) grid_y: usize,
    pub(super) std3: u32,
    pub(super) std4: u32,
    pub(super) std5: u32,
}

pub(super) const NATURAL_SEED: Stages = Stages {
    grid_y: 2,
    std3: 1_410_305_108,
    std4: 2_131_318_437,
    std5: 2_134_860_938,
};

pub(super) const FORCED_SEEDS: [Stages; 3] = [
    // 0x12345678
    Stages {
        grid_y: 2,
        std3: 985_678_915,
        std4: 1_990_207_216,
        std5: 3_860_814_012,
    },
    // 0xCAFEBABF
    Stages {
        grid_y: 2,
        std3: 1_477_956_308,
        std4: 436_971_301,
        std5: 3_196_431_495,
    },
    // 0x0BADF00D
    Stages {
        grid_y: 3,
        std3: 3_889_763_896,
        std4: 4_124_795_289,
        std5: 2_379_107_274,
    },
];

/// Steps 1 to 4 of the first floor, from the state at step 3's entry.
/// Returns the RNG state after steps 3 and 4.
pub(super) fn first_floor_steps(grid_y: usize, std3: u32) -> (u32, u32, Floor, Grid) {
    let mut rng = DungeonRng::from_state(std3);
    let mut floor = Floor::new();
    let (xs, ys) = grid_bounds(4, grid_y);
    let mut grid = Grid::new(4, grid_y, GridMode::LeftHalf);
    assign_rooms(&mut grid, 5, &mut rng);
    let after_std3 = rng.state();
    place_rooms(&mut floor, &mut grid, &xs, &ys, 0, false, &mut rng);
    (after_std3, rng.state(), floor, grid)
}

/// Walk length (floor-properties byte `+0x05`) of the first floor, pinned by
/// the RNG budget: the walk draws two numbers a step and the dead-end pass
/// draws none on these grids, so 33 steps need 15 walk steps.
pub(super) const FIRST_FLOOR_WALK_STEPS: u8 = 15;

/// The dungeon RNG state at the entry of step 6 (the end of step 5), in the
/// order of [`NATURAL_SEED`] and [`FORCED_SEEDS`], from the retail ROM.
/// Step 5 takes 33 RNG steps for the natural, `0x12345678` and `0x0BADF00D`
/// seeds and 34 for `0xCAFEBABF`.
pub(super) const STEP6_ENTRY: [u32; 4] = [3_888_478_419, 958_992_781, 96_248_885, 756_241_683];

/// Steps 1 to 7 of the first floor from the recorded states.
pub(super) fn floor_before_features(
    grid_y: usize,
    std3: u32,
    std5: u32,
) -> (Floor, Grid, DungeonRng) {
    let (_, _, mut floor, mut grid) = first_floor_steps(grid_y, std3);
    let mut rng = DungeonRng::from_state(std5);
    assign_connections(&mut grid, FIRST_FLOOR_WALK_STEPS, false, &mut rng);
    let (xs, ys) = grid_bounds(4, grid_y);
    create_hallways(&mut floor, &mut grid, &xs, &ys, false, &mut rng);
    ensure_connected_grid(&mut floor, &mut grid, &xs, &ys, &mut rng);
    (floor, grid, rng)
}

/// The seed behind row `i` of [`FINISH_ROWS`]: the natural seed, the three
/// forced seeds, then [`ENSURE_SEEDS`]. Returns the grid height and the
/// RNG states at the entries of steps 3 and 5.
pub(super) fn seed_row(i: usize) -> (usize, u32, u32) {
    match i {
        0 => (NATURAL_SEED.grid_y, NATURAL_SEED.std3, NATURAL_SEED.std5),
        1..=3 => {
            let s = &FORCED_SEEDS[i - 1];
            (s.grid_y, s.std3, s.std5)
        }
        _ => {
            let &(grid_y, std3, std5, ..) = &ENSURE_SEEDS[i - 4];
            (grid_y, std3, std5)
        }
    }
}

pub(super) fn unset_spawn_state() -> SpawnState {
    SpawnState {
        leader: (-1, -1),
        stairs: (-1, -1),
        stairs_room: 0,
        house_room: NO_ROOM,
    }
}

/// The RNG steps from `from` to `to`.
pub(super) fn steps_between(from: u32, to: u32) -> usize {
    let mut rng = DungeonRng::from_state(from);
    let mut steps = 0;
    while rng.state() != to {
        rng.next_u16();
        steps += 1;
    }
    steps
}

/// A floor of one 10 x 6 room (room 3) in an otherwise walled map.
pub(super) fn one_room_floor() -> Floor {
    let mut floor = Floor::new();
    for x in 5..15 {
        for y in 5..11 {
            open_tile(&mut floor, x, y, 3);
        }
    }
    floor
}

pub(super) fn steps_from(seed: u32, n: usize) -> DungeonRng {
    let mut expected = DungeonRng::new(seed);
    for _ in 0..n {
        expected.next_u16();
    }
    expected
}

/// More forced seeds where step 7 changes the floor, from the retail ROM:
/// the grid height, the RNG state at the entry of steps 3, 5 and 8, and
/// `tilesFnv1a` at the entry of step 8. They change the RNG by 0 to 10 draws
/// and dig, wall off anchors and erase rooms (23 of 36 seeds tried).
pub(super) const ENSURE_SEEDS: &[(usize, u32, u32, u32, u64)] = &[
    // 0x08D12DFD
    (
        2,
        1_976_947_032,
        284_701_749,
        504_553_352,
        0x7aa6_256a_a9d6_cf3e,
    ),
    // 0x11A25BFA
    (
        3,
        2_937_234_321,
        1_860_216_811,
        1_083_456_640,
        0xbc4c_fafe_a003_4b05,
    ),
    // 0x28B7BC6F
    (
        3,
        3_280_667_150,
        394_156_293,
        3_075_025_184,
        0xed95_bbd0_b9c1_d18b,
    ),
    // 0x2E2AC0EA
    (
        2,
        278_952_215,
        898_684_437,
        818_453_974,
        0xbc4c_fafe_a003_4b05,
    ),
    // 0x36FBEEE7
    (
        3,
        3_033_275_370,
        3_731_767_195,
        785_028_812,
        0xbc4c_fafe_a003_4b05,
    ),
    // 0x3C6EF362
    (
        3,
        2_733_681_987,
        2_735_416_536,
        2_388_364_781,
        0x97a2_8fad_e62b_87c6,
    ),
    // 0x3FCD1CE4
    (
        3,
        2_617_097_491,
        3_091_852_748,
        2_402_063_198,
        0xfce3_338f_d2b5_541d,
    ),
    // 0x4540215F
    (
        3,
        3_289_384_834,
        3_735_770_515,
        4_142_196_411,
        0xacc0_685b_f00f_e8c4,
    ),
    // 0x538453D7
    (
        2,
        475_179_094,
        2_983_244_959,
        3_689_695_638,
        0x5c97_6138_91eb_e191,
    ),
    // 0x5C5581D4
    (
        2,
        1_815_861_487,
        3_747_341_869,
        2_242_055_630,
        0xfccd_8013_5d37_f380,
    ),
    // 0x6A99B44C
    (
        3,
        3_385_425_883,
        2_404_653_519,
        2_775_422_417,
        0xf102_551e_60fb_401c,
    ),
    // 0x78DDE6C4
    (
        3,
        3_641_535_347,
        189_740_765,
        4_203_639_610,
        0xbc4c_fafe_a003_4b05,
    ),
    // 0x8A8042BE
    (
        3,
        2_809_179_589,
        602_133_439,
        3_326_839_150,
        0xe373_ce19_eb33_11c3,
    ),
    // 0x8FF34739
    (
        3,
        2_304_828_844,
        527_474_027,
        1_615_930_158,
        0x4245_b5f2_2b37_19d8,
    ),
    // 0x98C47536
    (
        3,
        3_902_873_959,
        1_344_564_337,
        3_808_655_134,
        0x1c24_261f_1645_50ea,
    ),
    // 0xA195A333
    (
        3,
        4_281_705_724,
        2_454_085_806,
        244_803_382,
        0x0472_d239_7daa_bc69,
    ),
    // 0xA708A7AE
    (
        3,
        3_853_845_675,
        2_451_130_894,
        804_935_811,
        0xbc4c_fafe_a003_4b05,
    ),
    // 0xB54CDA26
    (
        2,
        1_249_533_463,
        2_240_918_293,
        774_831_830,
        0xbc4c_fafe_a003_4b05,
    ),
    // 0xBE1E0823
    (
        3,
        2_238_119_330,
        2_333_177_289,
        1_679_710_362,
        0xbc4c_fafe_a003_4b05,
    ),
    // 0xCC623A9B
    (
        3,
        3_417_439_566,
        1_590_288_527,
        4_060_182_839,
        0xa92d_97a5_acc8_b7e2,
    ),
    // 0xEC48C90D
    (
        3,
        2_841_193_272,
        3_064_137_930,
        1_634_106_075,
        0xbc4c_fafe_a003_4b05,
    ),
    // 0xF1BBCD88
    (
        3,
        3_513_480_615,
        3_226_624_689,
        2_074_527_326,
        0xbc4c_fafe_a003_4b05,
    ),
    // 0xFA8CFB85
    (
        3,
        4_002_331_848,
        490_432_218,
        3_283_895_198,
        0xee83_2232_f3d3_0df3,
    ),
];
