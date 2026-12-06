use super::*;
use super::super::grid::tiles_fnv1a;
use super::super::test_support::floor_before_features;

    /// One run of steps 8 to 10 on the retail ROM, from
    /// `floor_stages.py --force-chance ... [--maze-gate]`: the three chances
    /// forced on the steps, whether dungeon `+0x34B6` was set to -1 at step
    /// 8's entry, the dungeon RNG state and `tilesFnv1a` at the entries of
    /// steps 9, 10 and 11, and the state the steps left in the floor-wide
    /// data at step 11's entry.
    struct FeatureRun {
        chances: [i32; 3],
        maze_gate: bool,
        checkpoints: [(u32, u64); 3],
        maze: bool,
        monster_house: bool,
        shop: bool,
        centre: (u16, u16),
        rect: [i32; 4],
        bounds: [i32; 4],
        house_room: u8,
    }

    /// A forced seed (or the natural one) of the first floor: grid height and
    /// the dungeon RNG state at the entries of steps 3 and 5, then its runs.
    struct FeatureRow {
        grid_y: usize,
        std3: u32,
        std5: u32,
        runs: &'static [FeatureRun],
    }


    /// Rows: the natural seed and the three forced seeds with the four
    /// configurations (maze only, shop only, house only, all three), then 23
    /// more forced seeds with all three.
    const FEATURE_ROWS: &[FeatureRow] = &[
        // natural seed
        FeatureRow {
            grid_y: 2,
            std3: 1410305108,
            std5: 2134860938,
            runs: &[
                FeatureRun {
                    chances: [100, 0, 0],
                    maze_gate: true,
                    checkpoints: [
                        (1634322581, 0x99dd_76b2_c541_3162),
                        (1634322581, 0x99dd_76b2_c541_3162),
                        (1634322581, 0x99dd_76b2_c541_3162),
                    ],
                    maze: true,
                    monster_house: false,
                    shop: false,
                    centre: (65535, 65535),
                    rect: [-1, -1, -1, -1],
                    bounds: [0, 0, 0, 0],
                    house_room: 255,
                },
                FeatureRun {
                    chances: [0, 100, 0],
                    maze_gate: false,
                    checkpoints: [
                        (717111574, 0x08aa_8f91_334e_3d50),
                        (1798613775, 0x312b_6d1e_5783_7670),
                        (1798613775, 0x312b_6d1e_5783_7670),
                    ],
                    maze: false,
                    monster_house: false,
                    shop: true,
                    centre: (6, 26),
                    rect: [5, 25, 8, 28],
                    bounds: [5, 25, 7, 27],
                    house_room: 255,
                },
                FeatureRun {
                    chances: [0, 0, 100],
                    maze_gate: false,
                    checkpoints: [
                        (717111574, 0x08aa_8f91_334e_3d50),
                        (717111574, 0x08aa_8f91_334e_3d50),
                        (2957822255, 0x021a_66d9_f9b5_bfd0),
                    ],
                    maze: false,
                    monster_house: true,
                    shop: false,
                    centre: (65535, 65535),
                    rect: [-1, -1, -1, -1],
                    bounds: [0, 0, 0, 0],
                    house_room: 2,
                },
                FeatureRun {
                    chances: [100, 100, 100],
                    maze_gate: true,
                    checkpoints: [
                        (1634322581, 0x99dd_76b2_c541_3162),
                        (2204092330, 0xf710_fd9b_97a0_cde2),
                        (983766035, 0xf710_fd9b_97a0_cde2),
                    ],
                    maze: true,
                    monster_house: false,
                    shop: true,
                    centre: (20, 24),
                    rect: [17, 19, 24, 29],
                    bounds: [17, 19, 23, 28],
                    house_room: 255,
                },
            ],
        },
        // 0x12345678
        FeatureRow {
            grid_y: 2,
            std3: 985678915,
            std5: 3860814012,
            runs: &[
                FeatureRun {
                    chances: [100, 0, 0],
                    maze_gate: true,
                    checkpoints: [
                        (521387549, 0xbe2e_be97_cb90_b781),
                        (521387549, 0xbe2e_be97_cb90_b781),
                        (521387549, 0xbe2e_be97_cb90_b781),
                    ],
                    maze: true,
                    monster_house: false,
                    shop: false,
                    centre: (65535, 65535),
                    rect: [-1, -1, -1, -1],
                    bounds: [0, 0, 0, 0],
                    house_room: 255,
                },
                FeatureRun {
                    chances: [0, 100, 0],
                    maze_gate: false,
                    checkpoints: [
                        (4001168455, 0x6185_0823_cb3c_1bb3),
                        (528987620, 0xba23_8e86_db30_a813),
                        (528987620, 0xba23_8e86_db30_a813),
                    ],
                    maze: false,
                    monster_house: false,
                    shop: true,
                    centre: (7, 11),
                    rect: [5, 10, 10, 13],
                    bounds: [5, 10, 9, 12],
                    house_room: 255,
                },
                FeatureRun {
                    chances: [0, 0, 100],
                    maze_gate: false,
                    checkpoints: [
                        (4001168455, 0x6185_0823_cb3c_1bb3),
                        (4001168455, 0x6185_0823_cb3c_1bb3),
                        (4245128324, 0x1654_d903_9acb_fa73),
                    ],
                    maze: false,
                    monster_house: true,
                    shop: false,
                    centre: (65535, 65535),
                    rect: [-1, -1, -1, -1],
                    bounds: [0, 0, 0, 0],
                    house_room: 3,
                },
                FeatureRun {
                    chances: [100, 100, 100],
                    maze_gate: true,
                    checkpoints: [
                        (521387549, 0xbe2e_be97_cb90_b781),
                        (548743762, 0x020e_2f56_7b73_dbe1),
                        (2611230811, 0x020e_2f56_7b73_dbe1),
                    ],
                    maze: true,
                    monster_house: false,
                    shop: true,
                    centre: (7, 11),
                    rect: [5, 10, 10, 13],
                    bounds: [5, 10, 9, 12],
                    house_room: 255,
                },
            ],
        },
        // 0xCAFEBABF
        FeatureRow {
            grid_y: 2,
            std3: 1477956308,
            std5: 3196431495,
            runs: &[
                FeatureRun {
                    chances: [100, 0, 0],
                    maze_gate: true,
                    checkpoints: [
                        (35589997, 0x9202_d91f_d697_3383),
                        (35589997, 0x9202_d91f_d697_3383),
                        (35589997, 0x9202_d91f_d697_3383),
                    ],
                    maze: true,
                    monster_house: false,
                    shop: false,
                    centre: (65535, 65535),
                    rect: [-1, -1, -1, -1],
                    bounds: [0, 0, 0, 0],
                    house_room: 255,
                },
                FeatureRun {
                    chances: [0, 100, 0],
                    maze_gate: false,
                    checkpoints: [
                        (2147750935, 0xf251_6ef3_4075_0e51),
                        (1760264948, 0xbcf8_9554_27aa_08b1),
                        (1760264948, 0xbcf8_9554_27aa_08b1),
                    ],
                    maze: false,
                    monster_house: false,
                    shop: true,
                    centre: (8, 21),
                    rect: [7, 19, 10, 24],
                    bounds: [7, 19, 9, 23],
                    house_room: 255,
                },
                FeatureRun {
                    chances: [0, 0, 100],
                    maze_gate: false,
                    checkpoints: [
                        (2147750935, 0xf251_6ef3_4075_0e51),
                        (2147750935, 0xf251_6ef3_4075_0e51),
                        (1244314004, 0xb572_543d_5347_e291),
                    ],
                    maze: false,
                    monster_house: true,
                    shop: false,
                    centre: (65535, 65535),
                    rect: [-1, -1, -1, -1],
                    bounds: [0, 0, 0, 0],
                    house_room: 1,
                },
                FeatureRun {
                    chances: [100, 100, 100],
                    maze_gate: true,
                    checkpoints: [
                        (35589997, 0x9202_d91f_d697_3383),
                        (1749313250, 0xa790_f224_de00_0663),
                        (3196669227, 0xa790_f224_de00_0663),
                    ],
                    maze: true,
                    monster_house: false,
                    shop: true,
                    centre: (8, 21),
                    rect: [7, 19, 10, 24],
                    bounds: [7, 19, 9, 23],
                    house_room: 255,
                },
            ],
        },
        // 0x0BADF00D
        FeatureRow {
            grid_y: 3,
            std3: 3889763896,
            std5: 2379107274,
            runs: &[
                FeatureRun {
                    chances: [100, 0, 0],
                    maze_gate: true,
                    checkpoints: [
                        (2402210748, 0x48c3_24d9_d0d0_4e97),
                        (2402210748, 0x48c3_24d9_d0d0_4e97),
                        (2402210748, 0x48c3_24d9_d0d0_4e97),
                    ],
                    maze: true,
                    monster_house: false,
                    shop: false,
                    centre: (65535, 65535),
                    rect: [-1, -1, -1, -1],
                    bounds: [0, 0, 0, 0],
                    house_room: 255,
                },
                FeatureRun {
                    chances: [0, 100, 0],
                    maze_gate: false,
                    checkpoints: [
                        (4249534461, 0x3299_603e_f26a_4dfd),
                        (318166962, 0x4302_16fe_d41d_9f7d),
                        (318166962, 0x4302_16fe_d41d_9f7d),
                    ],
                    maze: false,
                    monster_house: false,
                    shop: true,
                    centre: (20, 15),
                    rect: [18, 13, 23, 17],
                    bounds: [18, 13, 22, 16],
                    house_room: 255,
                },
                FeatureRun {
                    chances: [0, 0, 100],
                    maze_gate: false,
                    checkpoints: [
                        (4249534461, 0x3299_603e_f26a_4dfd),
                        (4249534461, 0x3299_603e_f26a_4dfd),
                        (146444626, 0xe9b1_2e60_556c_82bd),
                    ],
                    maze: false,
                    monster_house: true,
                    shop: false,
                    centre: (65535, 65535),
                    rect: [-1, -1, -1, -1],
                    bounds: [0, 0, 0, 0],
                    house_room: 0,
                },
                FeatureRun {
                    chances: [100, 100, 100],
                    maze_gate: true,
                    checkpoints: [
                        (2402210748, 0x48c3_24d9_d0d0_4e97),
                        (471689613, 0xdf09_4233_b872_bc57),
                        (2439132066, 0xdf09_4233_b872_bc57),
                    ],
                    maze: true,
                    monster_house: false,
                    shop: true,
                    centre: (20, 15),
                    rect: [18, 13, 23, 17],
                    bounds: [18, 13, 22, 16],
                    house_room: 255,
                },
            ],
        },
        // 0x08D12DFD
        FeatureRow {
            grid_y: 2,
            std3: 1976947032,
            std5: 284701749,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (1482685133, 0xb243_3346_3e2b_e8ea),
                    (2261251010, 0x67a9_33bc_14f8_760a),
                    (49119627, 0x67a9_33bc_14f8_760a),
                ],
                maze: true,
                monster_house: false,
                shop: true,
                centre: (20, 24),
                rect: [17, 22, 24, 27],
                bounds: [17, 22, 23, 26],
                house_room: 255,
            }],
        },
        // 0x11A25BFA
        FeatureRow {
            grid_y: 3,
            std3: 2937234321,
            std5: 1860216811,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (1129668225, 0xbc4c_fafe_a003_4b05),
                    (3786867654, 0xbc4c_fafe_a003_4b05),
                    (2790326047, 0xbc4c_fafe_a003_4b05),
                ],
                maze: false,
                monster_house: false,
                shop: false,
                centre: (65535, 65535),
                rect: [-1, -1, -1, -1],
                bounds: [0, 0, 0, 0],
                house_room: 255,
            }],
        },
        // 0x28B7BC6F
        FeatureRow {
            grid_y: 3,
            std3: 3280667150,
            std5: 394156293,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (1234432400, 0x99f8_655b_1034_795b),
                    (1485895729, 0x0fa2_f100_26ec_56bb),
                    (3318515286, 0x0fa2_f100_26ec_56bb),
                ],
                maze: true,
                monster_house: false,
                shop: true,
                centre: (6, 14),
                rect: [5, 13, 8, 16],
                bounds: [5, 13, 7, 15],
                house_room: 255,
            }],
        },
        // 0x2E2AC0EA
        FeatureRow {
            grid_y: 2,
            std3: 278952215,
            std5: 898684437,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (745109359, 0xbc4c_fafe_a003_4b05),
                    (1032167596, 0xbc4c_fafe_a003_4b05),
                    (2333460445, 0xbc4c_fafe_a003_4b05),
                ],
                maze: false,
                monster_house: false,
                shop: false,
                centre: (65535, 65535),
                rect: [-1, -1, -1, -1],
                bounds: [0, 0, 0, 0],
                house_room: 255,
            }],
        },
        // 0x36FBEEE7
        FeatureRow {
            grid_y: 3,
            std3: 3033275370,
            std5: 3731767195,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (1743667837, 0xbc4c_fafe_a003_4b05),
                    (4193686578, 0xbc4c_fafe_a003_4b05),
                    (2616171963, 0xbc4c_fafe_a003_4b05),
                ],
                maze: false,
                monster_house: false,
                shop: false,
                centre: (65535, 65535),
                rect: [-1, -1, -1, -1],
                bounds: [0, 0, 0, 0],
                house_room: 255,
            }],
        },
        // 0x3C6EF362
        FeatureRow {
            grid_y: 3,
            std3: 2733681987,
            std5: 2735416536,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (2138617104, 0x9a80_2fa2_5304_dbe2),
                    (3892828593, 0x240d_35a8_0294_cbe2),
                    (4028890582, 0x240d_35a8_0294_cbe2),
                ],
                maze: true,
                monster_house: false,
                shop: true,
                centre: (19, 15),
                rect: [17, 13, 22, 17],
                bounds: [17, 13, 21, 16],
                house_room: 255,
            }],
        },
        // 0x3FCD1CE4
        FeatureRow {
            grid_y: 3,
            std3: 2617097491,
            std5: 3091852748,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (2129276439, 0xfce3_338f_d2b5_541d),
                    (1227932916, 0x19f5_437c_0c5b_429d),
                    (3004051525, 0x19f5_437c_0c5b_429d),
                ],
                maze: false,
                monster_house: false,
                shop: true,
                centre: (7, 15),
                rect: [5, 13, 10, 17],
                bounds: [5, 13, 9, 16],
                house_room: 255,
            }],
        },
        // 0x4540215F
        FeatureRow {
            grid_y: 3,
            std3: 3289384834,
            std5: 3735770515,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (755158840, 0xa75c_4def_bf7a_42d4),
                    (3421306745, 0x20ec_8a2e_2ff7_b034),
                    (3922689470, 0x20ec_8a2e_2ff7_b034),
                ],
                maze: true,
                monster_house: false,
                shop: true,
                centre: (19, 15),
                rect: [17, 14, 22, 17],
                bounds: [17, 14, 21, 16],
                house_room: 255,
            }],
        },
        // 0x538453D7
        FeatureRow {
            grid_y: 2,
            std3: 475179094,
            std5: 2983244959,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (3453978614, 0x49be_58fb_03e9_7063),
                    (377360751, 0x8d0a_3456_2ae9_8363),
                    (2757502412, 0x8d0a_3456_2ae9_8363),
                ],
                maze: true,
                monster_house: false,
                shop: true,
                centre: (6, 24),
                rect: [3, 19, 10, 29],
                bounds: [3, 19, 9, 28],
                house_room: 255,
            }],
        },
        // 0x5C5581D4
        FeatureRow {
            grid_y: 2,
            std3: 1815861487,
            std5: 3747341869,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (1677308003, 0xdd63_be75_c4fd_fb92),
                    (775123696, 0x6cd2_3517_3bcc_3d92),
                    (3694438577, 0x6cd2_3517_3bcc_3d92),
                ],
                maze: true,
                monster_house: false,
                shop: true,
                centre: (19, 25),
                rect: [17, 21, 22, 29],
                bounds: [17, 21, 21, 28],
                house_room: 255,
            }],
        },
        // 0x6A99B44C
        FeatureRow {
            grid_y: 3,
            std3: 3385425883,
            std5: 2404653519,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (1659966976, 0xea56_ffab_9e1f_a316),
                    (2369589345, 0xbbac_53ba_bff8_dd96),
                    (3209961798, 0xbbac_53ba_bff8_dd96),
                ],
                maze: true,
                monster_house: false,
                shop: true,
                centre: (5, 5),
                rect: [3, 3, 8, 7],
                bounds: [3, 3, 7, 6],
                house_room: 255,
            }],
        },
        // 0x78DDE6C4
        FeatureRow {
            grid_y: 3,
            std3: 3641535347,
            std5: 189740765,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (3769889763, 0xbc4c_fafe_a003_4b05),
                    (2661667952, 0xbc4c_fafe_a003_4b05),
                    (1480958001, 0xbc4c_fafe_a003_4b05),
                ],
                maze: false,
                monster_house: false,
                shop: false,
                centre: (65535, 65535),
                rect: [-1, -1, -1, -1],
                bounds: [0, 0, 0, 0],
                house_room: 255,
            }],
        },
        // 0x8A8042BE
        FeatureRow {
            grid_y: 3,
            std3: 2809179589,
            std5: 602133439,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (2446231134, 0xdc56_56ae_4b40_55ed),
                    (441017463, 0x47d0_1ca3_6273_54cd),
                    (4234756084, 0x47d0_1ca3_6273_54cd),
                ],
                maze: true,
                monster_house: false,
                shop: true,
                centre: (20, 4),
                rect: [18, 3, 23, 6],
                bounds: [18, 3, 22, 5],
                house_room: 255,
            }],
        },
        // 0x8FF34739
        FeatureRow {
            grid_y: 3,
            std3: 2304828844,
            std5: 527474027,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (4233802329, 0xf85b_3582_03d6_515c),
                    (745489406, 0x4a6e_893e_13ac_633c),
                    (2535505207, 0x4a6e_893e_13ac_633c),
                ],
                maze: true,
                monster_house: false,
                shop: true,
                centre: (6, 14),
                rect: [4, 13, 9, 16],
                bounds: [4, 13, 8, 15],
                house_room: 255,
            }],
        },
        // 0x98C47536
        FeatureRow {
            grid_y: 3,
            std3: 3902873959,
            std5: 1344564337,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (3950004238, 0xf533_f6a3_01c4_6d3e),
                    (1314137831, 0x87e2_d9c3_aa48_9a1e),
                    (3803891236, 0x87e2_d9c3_aa48_9a1e),
                ],
                maze: true,
                monster_house: false,
                shop: true,
                centre: (19, 4),
                rect: [17, 3, 22, 6],
                bounds: [17, 3, 21, 5],
                house_room: 255,
            }],
        },
        // 0xA195A333
        FeatureRow {
            grid_y: 3,
            std3: 4281705724,
            std5: 2454085806,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (257296975, 0x0472_d239_7daa_bc69),
                    (4106879756, 0x8308_338c_1bf2_0fa9),
                    (2876946365, 0x8308_338c_1bf2_0fa9),
                ],
                maze: false,
                monster_house: false,
                shop: true,
                centre: (21, 5),
                rect: [19, 3, 24, 7],
                bounds: [19, 3, 23, 6],
                house_room: 255,
            }],
        },
        // 0xA708A7AE
        FeatureRow {
            grid_y: 3,
            std3: 3853845675,
            std5: 2451130894,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (3755740336, 0xbc4c_fafe_a003_4b05),
                    (1002191825, 0xbc4c_fafe_a003_4b05),
                    (1117131894, 0xbc4c_fafe_a003_4b05),
                ],
                maze: false,
                monster_house: false,
                shop: false,
                centre: (65535, 65535),
                rect: [-1, -1, -1, -1],
                bounds: [0, 0, 0, 0],
                house_room: 255,
            }],
        },
        // 0xB54CDA26
        FeatureRow {
            grid_y: 2,
            std3: 1249533463,
            std5: 2240918293,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (343456879, 0xbc4c_fafe_a003_4b05),
                    (3735443884, 0xbc4c_fafe_a003_4b05),
                    (2037499101, 0xbc4c_fafe_a003_4b05),
                ],
                maze: false,
                monster_house: false,
                shop: false,
                centre: (65535, 65535),
                rect: [-1, -1, -1, -1],
                bounds: [0, 0, 0, 0],
                house_room: 255,
            }],
        },
        // 0xBE1E0823
        FeatureRow {
            grid_y: 3,
            std3: 2238119330,
            std5: 2333177289,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (1627689667, 0xbc4c_fafe_a003_4b05),
                    (763949776, 0xbc4c_fafe_a003_4b05),
                    (1516157969, 0xbc4c_fafe_a003_4b05),
                ],
                maze: false,
                monster_house: false,
                shop: false,
                centre: (65535, 65535),
                rect: [-1, -1, -1, -1],
                bounds: [0, 0, 0, 0],
                house_room: 255,
            }],
        },
        // 0xCC623A9B
        FeatureRow {
            grid_y: 3,
            std3: 3417439566,
            std5: 1590288527,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (605186286, 0xf1e2_6a50_f80b_1790),
                    (3562049351, 0x7b82_47d4_5ff1_5030),
                    (2365330436, 0x7b82_47d4_5ff1_5030),
                ],
                maze: true,
                monster_house: false,
                shop: true,
                centre: (6, 15),
                rect: [4, 14, 9, 17],
                bounds: [4, 14, 8, 16],
                house_room: 255,
            }],
        },
        // 0xEC48C90D
        FeatureRow {
            grid_y: 3,
            std3: 2841193272,
            std5: 3064137930,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (3698024808, 0xbc4c_fafe_a003_4b05),
                    (1792820329, 0xbc4c_fafe_a003_4b05),
                    (1797521518, 0xbc4c_fafe_a003_4b05),
                ],
                maze: false,
                monster_house: false,
                shop: false,
                centre: (65535, 65535),
                rect: [-1, -1, -1, -1],
                bounds: [0, 0, 0, 0],
                house_room: 255,
            }],
        },
        // 0xF1BBCD88
        FeatureRow {
            grid_y: 3,
            std3: 3513480615,
            std5: 3226624689,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (2899397911, 0xbc4c_fafe_a003_4b05),
                    (2866249716, 0xbc4c_fafe_a003_4b05),
                    (157218629, 0xbc4c_fafe_a003_4b05),
                ],
                maze: false,
                monster_house: false,
                shop: false,
                centre: (65535, 65535),
                rect: [-1, -1, -1, -1],
                bounds: [0, 0, 0, 0],
                house_room: 255,
            }],
        },
        // 0xFA8CFB85
        FeatureRow {
            grid_y: 3,
            std3: 4002331848,
            std5: 490432218,
            runs: &[FeatureRun {
                chances: [100, 100, 100],
                maze_gate: true,
                checkpoints: [
                    (1811794642, 0xb7e1_9d1b_1850_4419),
                    (1540390971, 0xdc0e_f1e2_9b4e_af59),
                    (4062879816, 0xdc0e_f1e2_9b4e_af59),
                ],
                maze: true,
                monster_house: false,
                shop: true,
                centre: (20, 5),
                rect: [17, 3, 24, 7],
                bounds: [17, 3, 23, 6],
                house_room: 255,
            }],
        },
    ];

    #[test]
    fn maze_shop_and_monster_house_match_the_retail_floors() {
        for (i, row) in FEATURE_ROWS.iter().enumerate() {
            for (j, run) in row.runs.iter().enumerate() {
                let (mut floor, mut grid, mut rng) =
                    floor_before_features(row.grid_y, row.std3, row.std5);
                let mut features = RoomFeatures::default();
                let [maze, shop, house] = run.chances;
                let mut seen = Vec::new();
                generate_maze_room(
                    &mut floor,
                    &mut grid,
                    maze,
                    run.maze_gate,
                    &mut features,
                    &mut rng,
                );
                seen.push((rng.state(), tiles_fnv1a(&floor)));
                generate_shop(&mut floor, &mut grid, shop, 0, &mut features, &mut rng);
                seen.push((rng.state(), tiles_fnv1a(&floor)));
                generate_monster_house(
                    &mut floor,
                    &mut grid,
                    house,
                    0,
                    false,
                    &mut features,
                    &mut rng,
                );
                seen.push((rng.state(), tiles_fnv1a(&floor)));
                let what = format!("row {i}, run {j}");
                assert_eq!(seen, run.checkpoints, "{what}: RNG state and tiles");
                assert_eq!(features.maze, run.maze, "{what}: maze");
                assert_eq!(features.monster_house, run.monster_house, "{what}: house");
                assert_eq!(features.shop, run.shop, "{what}: shop");
                assert_eq!(features.shop_centre, run.centre, "{what}: centre");
                assert_eq!(features.shop_rect, run.rect, "{what}: rect");
                assert_eq!(features.shop_bounds, run.bounds, "{what}: bounds");
                assert_eq!(
                    features.monster_house_room, run.house_room,
                    "{what}: house room"
                );
            }
        }
    }

