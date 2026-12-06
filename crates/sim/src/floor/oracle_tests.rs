use super::cleanup::tests::{END_ROWS, SHOP_END_ROWS, TEST_SHOP_CHANCES};
use super::spawns::tests::SPAWN_ROWS;
use super::test_support::{FIRST_FLOOR_WALK_STEPS, NATURAL_SEED};
use super::*;
use crate::rng::DungeonRng;

/// The dungeon RNG state at `GenerateFloor`'s entry for the natural seed:
/// [`NATURAL_SEED`]'s step-3 state, 11 LCG steps back (the prologue's
/// budget in `docs/re/dungeon-generation.md`).
fn natural_entry() -> u32 {
    // Inverse of the LCG multiplier mod 2^32 (Newton's iteration).
    let mut inv = crate::rng::LCG_MULTIPLIER;
    for _ in 0..5 {
        inv = inv.wrapping_mul(2u32.wrapping_sub(crate::rng::LCG_MULTIPLIER.wrapping_mul(inv)));
    }
    (0..11).fold(NATURAL_SEED.std3, |s, _| {
        s.wrapping_sub(1).wrapping_mul(inv)
    })
}

/// The first floor of a new game as `GenerateFloor` sees it, with the
/// bytes the recorded rows pin (room density 5, walk 15, monster density 4,
/// two items, five extra hallways) and every chance 0.
fn first_floor_props() -> crate::floor_gen::FloorProperties {
    crate::floor_gen::FloorProperties {
        layout: 1,
        room_density: 5,
        byte_05: FIRST_FLOOR_WALK_STEPS,
        byte_06: 4,
        byte_0f: 2,
        byte_13: 5,
        ..Default::default()
    }
}

/// RNG state, `spawnFnv1a` and `tilesFnv1a` at `GenerateFloor`'s return.
type FloorEnd = (u32, u64, u64);

/// Runs `GenerateFloor` with the ported steps from `entry` and returns the
/// RNG state, `spawnFnv1a`, `tilesFnv1a`, leader and stairs at its return.
fn whole_floor(
    entry: u32,
    props: &crate::floor_gen::FloorProperties,
    steps: &mut crate::floor_gen::PortedSteps,
) -> (FloorEnd, (i16, i16), (i16, i16)) {
    let mut floor = Floor::new();
    let mut rng = DungeonRng::from_state(entry);
    let mut g = crate::floor_gen::GenState::default();
    crate::floor_gen::generate_floor(props, false, &mut floor, &mut rng, &mut g, steps, false)
        .expect("runs to the end");
    let end = (rng.state(), spawn_fnv1a(&floor), tiles_fnv1a(&floor));
    (end, g.stairs_a, g.stairs_b)
}

/// `GenerateFloor` end to end with [`crate::floor_gen::PortedSteps`]: from
/// the RNG state at its entry to the RNG state, spawn hash and tile hash
/// recorded at `GenerateFloorEnd`, for the rows of [`END_ROWS`] (natural
/// seed, the forced seeds, the forced monster houses) and the forced shops
/// of [`SHOP_END_ROWS`].
#[test]
fn generate_floor_matches_the_retail_floors_end_to_end() {
    let seeds = [natural_entry(), 0x1234_5678, 0xCAFE_BABF, 0x0BAD_F00D];
    let mut prologue = DungeonRng::from_state(seeds[0]);
    let plan = plan_layout(1, &mut prologue);
    assert!(matches!(
        plan,
        LayoutPlan::Standard {
            grid_x: 4,
            grid_y: 2,
            ..
        }
    ));
    assert_eq!(prologue.state(), NATURAL_SEED.std3, "natural entry");

    for row in END_ROWS {
        let spawn = &SPAWN_ROWS[row.spawn_row];
        // Rows 0 to 3 are the four seeds; rows 7 to 9 their forced houses.
        let seed = seeds[if spawn.house {
            row.spawn_row - 6
        } else {
            row.spawn_row
        }];
        let props = crate::floor_gen::FloorProperties {
            byte_06: row.density,
            byte_08: if spawn.house { 100 } else { 0 },
            byte_0f: spawn.counts.items,
            byte_10: spawn.counts.traps,
            byte_14: spawn.counts.buried,
            ..first_floor_props()
        };
        let mut steps = crate::floor_gen::PortedSteps {
            byte_64d: u8::from(spawn.trap_flag),
            ..Default::default()
        };
        let (end, leader, stairs) = whole_floor(seed, &props, &mut steps);
        let what = format!("spawn row {}", row.spawn_row);
        assert_eq!(end, (row.resolve.0, row.resolve.1, row.end_tiles), "{what}");
        assert_eq!(
            (leader, stairs),
            (spawn.leader, spawn.stairs),
            "{what}: pairs"
        );
    }

    for (seed, (_, end, rect)) in seeds[1..].iter().zip(SHOP_END_ROWS) {
        let props = crate::floor_gen::FloorProperties {
            byte_06: 8,
            byte_07: 100,
            ..first_floor_props()
        };
        let mut steps = crate::floor_gen::PortedSteps {
            shop_chances: TEST_SHOP_CHANCES,
            ..Default::default()
        };
        let (got, _, _) = whole_floor(*seed, &props, &mut steps);
        assert_eq!(got, end, "seed {seed:#x}: GenerateFloor's return");
        assert_eq!(steps.shop_rect, rect, "seed {seed:#x}: shop area");
    }
}

/// A whole floor as `floor_oracle.py` records it at `GenerateFloor`'s
/// return (`generateEnd`).
struct OracleFloor {
    /// Dungeon RNG state at `GenerateFloor`'s entry (`rngAtGenerate`).
    entry: u32,
    /// Floor-properties layout byte (`--layouts`).
    layout: u8,
    /// Dungeon RNG steps from `GenerateFloor`'s entry to its return.
    steps: u32,
    layout_fnv1a: u64,
    /// Stairs (dungeon `+0xC0BC`).
    stairs: (i16, i16),
    /// Distinct room numbers other than `0xFF`.
    rooms: usize,
    /// Tiles of terrain type 0 (wall) and 1 (floor); no other type occurs.
    terrain: (usize, usize),
}

const NATURAL_ENTRY: u32 = 0xB280_4D01;

/// `floor_oracle.py --seeds 0x12345678,0xCAFEBABF,0x0BADF00D --layouts
/// 0,8,11,2` plus the natural seed with `--layouts 1,0,8,11,2`, on the
/// first floor of a new game. Layout 1 of the forced seeds is the floor
/// the step tests check. The layout 3 row of seed `0x12345678` (outer
/// ring) comes from the run in `docs/re/outer-ring-floor.md`. The layout
/// 4, 6 and 7 rows (all three forced seeds) come from the run in
/// `docs/re/layout-cases-4-6-7.md`. The layout 5, 9 and 10 rows (all three
/// forced seeds) come from the run in `docs/re/layout-cases-5-9.md` and
/// `docs/re/layout-case-10.md`. The natural-seed rows of layouts 3 to 7, 9
/// and 10, and the layout 3 rows of seeds `0xCAFEBABF` and `0x0BADF00D`,
/// come from `floor_oracle.py --layouts 3,4,5,6,7,9,10` and `--seeds
/// 0xCAFEBABF,0x0BADF00D --layouts 3` (`docs/re/dungeon-generation.md`,
/// "Whole-floor golden test").
#[rustfmt::skip]
const ORACLE_FLOORS: &[OracleFloor] = &[
    OracleFloor { entry: NATURAL_ENTRY, layout: 1, steps: 1780, layout_fnv1a: 0xf56d_01ac_d18e_338a, stairs: (23, 8), rooms: 3, terrain: (1526, 266) },
    OracleFloor { entry: NATURAL_ENTRY, layout: 0, steps: 1157, layout_fnv1a: 0x3cc9_1b60_415e_e6a9, stairs: (50, 10), rooms: 5, terrain: (1489, 303) },
    OracleFloor { entry: NATURAL_ENTRY, layout: 8, steps: 1993, layout_fnv1a: 0x47da_d695_6e5c_b4f6, stairs: (16, 5), rooms: 6, terrain: (1417, 375) },
    OracleFloor { entry: NATURAL_ENTRY, layout: 11, steps: 2965, layout_fnv1a: 0x257a_4406_0201_455e, stairs: (37, 25), rooms: 5, terrain: (1395, 397) },
    OracleFloor { entry: NATURAL_ENTRY, layout: 2, steps: 18931, layout_fnv1a: 0x59c2_502f_7ea4_d88a, stairs: (16, 25), rooms: 1, terrain: (336, 1456) },
    OracleFloor { entry: NATURAL_ENTRY, layout: 3, steps: 1775, layout_fnv1a: 0xaf01_34a5_a457_49e0, stairs: (47, 11), rooms: 8, terrain: (1354, 438) },
    OracleFloor { entry: NATURAL_ENTRY, layout: 4, steps: 1638, layout_fnv1a: 0xea68_80b4_2276_6966, stairs: (15, 27), rooms: 10, terrain: (1424, 368) },
    OracleFloor { entry: NATURAL_ENTRY, layout: 5, steps: 4652, layout_fnv1a: 0xbbb7_c264_8b05_5f83, stairs: (17, 7), rooms: 2, terrain: (1309, 483) },
    OracleFloor { entry: NATURAL_ENTRY, layout: 6, steps: 1422, layout_fnv1a: 0x6f63_9213_60dd_a212, stairs: (35, 9), rooms: 5, terrain: (1589, 203) },
    OracleFloor { entry: NATURAL_ENTRY, layout: 7, steps: 1144, layout_fnv1a: 0xf833_754b_8eb8_b930, stairs: (26, 8), rooms: 5, terrain: (1597, 195) },
    OracleFloor { entry: NATURAL_ENTRY, layout: 9, steps: 3670, layout_fnv1a: 0x9798_0ee1_5916_4d2c, stairs: (7, 4), rooms: 7, terrain: (1265, 527) },
    OracleFloor { entry: NATURAL_ENTRY, layout: 10, steps: 2165, layout_fnv1a: 0x817b_4739_48e1_79c6, stairs: (5, 11), rooms: 12, terrain: (1412, 380) },
    OracleFloor { entry: 0x1234_5678, layout: 1, steps: 1741, layout_fnv1a: 0xeb41_617f_5f54_1eec, stairs: (7, 27), rooms: 4, terrain: (1544, 248) },
    OracleFloor { entry: 0x1234_5678, layout: 0, steps: 872, layout_fnv1a: 0x498c_795e_e834_0ccf, stairs: (28, 28), rooms: 4, terrain: (1531, 261) },
    OracleFloor { entry: 0x1234_5678, layout: 8, steps: 1669, layout_fnv1a: 0xefc9_74af_77dc_b079, stairs: (18, 15), rooms: 5, terrain: (1446, 346) },
    OracleFloor { entry: 0x1234_5678, layout: 11, steps: 2355, layout_fnv1a: 0xc401_ad50_932a_0e21, stairs: (10, 24), rooms: 5, terrain: (1440, 352) },
    OracleFloor { entry: 0x1234_5678, layout: 2, steps: 18919, layout_fnv1a: 0x7637_83d3_8829_f344, stairs: (47, 2), rooms: 1, terrain: (336, 1456) },
    OracleFloor { entry: 0xCAFE_BABF, layout: 1, steps: 957, layout_fnv1a: 0x6d25_8090_ff0c_2ae6, stairs: (20, 25), rooms: 2, terrain: (1647, 145) },
    OracleFloor { entry: 0xCAFE_BABF, layout: 0, steps: 1570, layout_fnv1a: 0x42a6_cccd_c899_1428, stairs: (15, 17), rooms: 6, terrain: (1497, 295) },
    OracleFloor { entry: 0xCAFE_BABF, layout: 8, steps: 1910, layout_fnv1a: 0x4f27_2499_e9a4_fd91, stairs: (34, 12), rooms: 6, terrain: (1439, 353) },
    OracleFloor { entry: 0xCAFE_BABF, layout: 11, steps: 1146, layout_fnv1a: 0x6fb1_cb91_6744_3e8b, stairs: (10, 24), rooms: 3, terrain: (1547, 245) },
    OracleFloor { entry: 0xCAFE_BABF, layout: 2, steps: 18935, layout_fnv1a: 0xa4ef_8030_d758_ce02, stairs: (4, 5), rooms: 1, terrain: (336, 1456) },
    OracleFloor { entry: 0xCAFE_BABF, layout: 3, steps: 1742, layout_fnv1a: 0x6a5f_f522_5979_25c2, stairs: (10, 20), rooms: 8, terrain: (1362, 430) },
    OracleFloor { entry: 0x0BAD_F00D, layout: 1, steps: 1013, layout_fnv1a: 0xa628_96b1_0175_2769, stairs: (21, 14), rooms: 3, terrain: (1620, 172) },
    OracleFloor { entry: 0x0BAD_F00D, layout: 0, steps: 2218, layout_fnv1a: 0x3f9a_bf88_082a_c4e8, stairs: (48, 25), rooms: 7, terrain: (1365, 427) },
    OracleFloor { entry: 0x0BAD_F00D, layout: 8, steps: 2440, layout_fnv1a: 0x5dae_48b3_df0d_9138, stairs: (9, 22), rooms: 4, terrain: (1397, 395) },
    OracleFloor { entry: 0x0BAD_F00D, layout: 11, steps: 1308, layout_fnv1a: 0x79a5_ecc5_4df8_d120, stairs: (7, 15), rooms: 4, terrain: (1564, 228) },
    OracleFloor { entry: 0x0BAD_F00D, layout: 2, steps: 18919, layout_fnv1a: 0x9303_2d63_0c77_26fe, stairs: (19, 15), rooms: 1, terrain: (336, 1456) },
    OracleFloor { entry: 0x0BAD_F00D, layout: 3, steps: 1804, layout_fnv1a: 0x893d_ac19_7324_491c, stairs: (44, 22), rooms: 8, terrain: (1342, 450) },
    OracleFloor { entry: 0x1234_5678, layout: 3, steps: 1683, layout_fnv1a: 0xc32e_3bac_3f2c_7b7b, stairs: (32, 20), rooms: 8, terrain: (1357, 435) },
    OracleFloor { entry: 0x1234_5678, layout: 4, steps: 1982, layout_fnv1a: 0x2f53_38a1_6f6f_b9d7, stairs: (38, 4), rooms: 10, terrain: (1389, 403) },
    OracleFloor { entry: 0x1234_5678, layout: 6, steps: 1593, layout_fnv1a: 0x65f1_cdca_27a5_0909, stairs: (47, 6), rooms: 5, terrain: (1557, 235) },
    OracleFloor { entry: 0x1234_5678, layout: 7, steps: 1083, layout_fnv1a: 0xd08f_12f5_7278_5e26, stairs: (27, 5), rooms: 5, terrain: (1600, 192) },
    OracleFloor { entry: 0xCAFE_BABF, layout: 4, steps: 2116, layout_fnv1a: 0x1873_607b_3552_b10c, stairs: (6, 21), rooms: 10, terrain: (1354, 438) },
    OracleFloor { entry: 0xCAFE_BABF, layout: 6, steps: 1461, layout_fnv1a: 0xf57c_00e6_0a5a_89dd, stairs: (29, 8), rooms: 5, terrain: (1582, 210) },
    OracleFloor { entry: 0xCAFE_BABF, layout: 7, steps: 1056, layout_fnv1a: 0xd9d0_0b39_a52d_2b02, stairs: (26, 13), rooms: 5, terrain: (1593, 199) },
    OracleFloor { entry: 0x0BAD_F00D, layout: 4, steps: 1971, layout_fnv1a: 0x0127_cd23_71e0_7e28, stairs: (39, 26), rooms: 10, terrain: (1354, 438) },
    OracleFloor { entry: 0x0BAD_F00D, layout: 6, steps: 1499, layout_fnv1a: 0x687c_36fe_6ef8_cc1b, stairs: (48, 7), rooms: 5, terrain: (1509, 283) },
    OracleFloor { entry: 0x0BAD_F00D, layout: 7, steps: 1130, layout_fnv1a: 0x9af2_a7c7_1273_3740, stairs: (28, 8), rooms: 5, terrain: (1578, 214) },
    OracleFloor { entry: 0x1234_5678, layout: 5, steps: 6172, layout_fnv1a: 0x3299_075e_e717_1e82, stairs: (44, 17), rooms: 2, terrain: (1134, 658) },
    OracleFloor { entry: 0x1234_5678, layout: 9, steps: 3417, layout_fnv1a: 0x5ca9_f5b0_f6d9_80ef, stairs: (9, 25), rooms: 7, terrain: (1283, 509) },
    OracleFloor { entry: 0x1234_5678, layout: 10, steps: 17037, layout_fnv1a: 0xf876_28c7_e77d_7d7f, stairs: (24, 5), rooms: 6, terrain: (1231, 561) },
    OracleFloor { entry: 0xCAFE_BABF, layout: 5, steps: 6298, layout_fnv1a: 0x4624_4661_1bbc_7748, stairs: (8, 11), rooms: 2, terrain: (1182, 610) },
    OracleFloor { entry: 0xCAFE_BABF, layout: 9, steps: 4088, layout_fnv1a: 0x844b_9129_9719_a99e, stairs: (23, 26), rooms: 7, terrain: (1206, 586) },
    OracleFloor { entry: 0xCAFE_BABF, layout: 10, steps: 7223, layout_fnv1a: 0x703b_c1e2_3f2b_1140, stairs: (25, 2), rooms: 13, terrain: (1394, 398) },
    OracleFloor { entry: 0x0BAD_F00D, layout: 5, steps: 5776, layout_fnv1a: 0x36f8_daac_461f_9d64, stairs: (6, 16), rooms: 2, terrain: (1176, 616) },
    OracleFloor { entry: 0x0BAD_F00D, layout: 9, steps: 3701, layout_fnv1a: 0x58b7_3219_8ae3_4dfb, stairs: (27, 14), rooms: 7, terrain: (1259, 533) },
    OracleFloor { entry: 0x0BAD_F00D, layout: 10, steps: 8078, layout_fnv1a: 0x0475_227e_048d_1bc3, stairs: (13, 4), rooms: 11, terrain: (1409, 383) },
];

/// Whole floors against `floor_oracle.py`: from the RNG state at
/// `GenerateFloor`'s entry, `generate_floor` with the ported steps must
/// use the same number of RNG steps and leave the same tiles (by
/// [`layout_fnv1a`]), stairs, room count and terrain counts as the game at
/// `GenerateFloor`'s return, for the natural seed and the three forced
/// seeds (`0x1234_5678`, `0xCAFE_BABF`, `0x0BAD_F00D`) on every layout byte
/// 0 to 11: 0, 1, 2, 3, 4 (crossroads), 5 (two rooms with a monster house),
/// 6 (line), 7 (cross), 8, 9 (beetle), 10 (outer rooms) and 11. Layout
/// bytes 12 to 15 have no row of their own (see
/// [`whole_floor_rows_cover_every_layout_variant`]).
///
/// Fixed rooms are not in this test. Their whole-floor check is
/// `tests/tests/fixed_rooms_rom.rs` (ROM-gated; its rows are in
/// `docs/re/fixed-rooms.md`). The coverage table is in
/// `docs/re/dungeon-generation.md`, "Whole-floor golden test".
#[test]
fn whole_floors_match_the_floor_oracle() {
    assert_eq!(natural_entry(), NATURAL_ENTRY);
    for want in ORACLE_FLOORS {
        let props = crate::floor_gen::FloorProperties {
            layout: want.layout,
            ..first_floor_props()
        };
        let mut floor = Floor::new();
        let mut rng = DungeonRng::from_state(want.entry);
        let mut g = crate::floor_gen::GenState::default();
        let mut steps = crate::floor_gen::PortedSteps::default();
        crate::floor_gen::generate_floor(
            &props, false, &mut floor, &mut rng, &mut g, &mut steps, false,
        )
        .expect("runs to the end");

        let mut end = want.entry;
        for _ in 0..want.steps {
            end = crate::rng::lcg_step(end);
        }
        let (mut rooms, mut terrain) = (std::collections::BTreeSet::new(), [0usize; 4]);
        for y in 0..HEIGHT as i32 {
            for x in 0..WIDTH as i32 {
                let tile = floor.tile(x, y).expect("in-map tile");
                terrain[usize::from(tile.terrain & 3)] += 1;
                if tile.room != NO_ROOM {
                    rooms.insert(tile.room);
                }
            }
        }
        let what = format!("entry {:#x}, layout {}", want.entry, want.layout);
        assert_eq!(rng.state(), end, "{what}: RNG steps");
        assert_eq!(layout_fnv1a(&floor), want.layout_fnv1a, "{what}: tiles");
        assert_eq!(g.stairs_b, want.stairs, "{what}: stairs");
        assert_eq!(rooms.len(), want.rooms, "{what}: rooms");
        assert_eq!(
            terrain,
            [want.terrain.0, want.terrain.1, 0, 0],
            "{what}: terrain"
        );
    }
}

/// Every `LayoutPlan` and `Layout` variant has a row in [`ORACLE_FLOORS`],
/// through the layout byte that `plan_layout` maps to it. The match in
/// `variant` is exhaustive, so a new variant fails to compile until it is
/// named; add it to `cases` and to `ORACLE_FLOORS` as well. Layout bytes
/// 12 to 15 take the standard generator like byte 0 and have no row of
/// their own.
#[test]
fn whole_floor_rows_cover_every_layout_variant() {
    fn variant(plan: LayoutPlan) -> &'static str {
        match plan {
            LayoutPlan::Standard {
                mode: GridMode::Full,
                ..
            } => "standard full",
            LayoutPlan::Standard {
                mode: GridMode::LeftHalf,
                ..
            } => "standard left half",
            LayoutPlan::Standard {
                mode: GridMode::LeftThreeQuarters,
                ..
            } => "standard left three quarters",
            LayoutPlan::OuterRooms { .. } => "outer rooms",
            LayoutPlan::Other(Layout::OneRoomMonsterHouse) => "one room monster house",
            LayoutPlan::Other(Layout::OuterRing) => "outer ring",
            LayoutPlan::Other(Layout::Crossroads) => "crossroads",
            LayoutPlan::Other(Layout::TwoRoomsMonsterHouse) => "two rooms monster house",
            LayoutPlan::Other(Layout::Line) => "line",
            LayoutPlan::Other(Layout::Cross) => "cross",
            LayoutPlan::Other(Layout::Beetle) => "beetle",
        }
    }
    let cases = [
        (0, "standard full"),
        (8, "standard full"),
        (1, "standard left half"),
        (11, "standard left three quarters"),
        (10, "outer rooms"),
        (2, "one room monster house"),
        (3, "outer ring"),
        (4, "crossroads"),
        (5, "two rooms monster house"),
        (6, "line"),
        (7, "cross"),
        (9, "beetle"),
    ];
    for (layout, name) in cases {
        let plan = plan_layout(layout, &mut DungeonRng::from_state(NATURAL_ENTRY));
        assert_eq!(variant(plan), name, "layout byte {layout}");
        for entry in [NATURAL_ENTRY, 0x1234_5678, 0xCAFE_BABF, 0x0BAD_F00D] {
            assert!(
                ORACLE_FLOORS
                    .iter()
                    .any(|f| f.layout == layout && f.entry == entry),
                "layout byte {layout}, entry {entry:#x}: no whole-floor row"
            );
        }
    }
}
