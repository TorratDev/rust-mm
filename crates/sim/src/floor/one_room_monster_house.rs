use super::*;
use crate::rng::DungeonRng;

use super::features::{RoomFeatures, generate_monster_house};

use super::grid::{Floor, Grid, open_tile, set_bounds};

/// The chance argument `GenerateOneRoomMonsterHouseFloor` passes to step 10,
/// so the house is always made when the other gates allow it.
const ONE_ROOM_HOUSE_CHANCE: i32 = 999;

/// `ov_0001::021506B0` (`GenerateOneRoomMonsterHouseFloor` in `pmd-red`; a
/// `[red-hypothesis]` name), layout case 2 and the fallback of
/// `GenerateFloor`: one 1 x 1 grid cell holding a room with a hallway mark,
/// spanning tiles `(2, 2)` to `(54, 30)` (ends excluded), all open floor of
/// room 0, then step 10 ([`generate_monster_house`]) with chance 999. Its RNG
/// draws are step 10's.
pub fn generate_one_room_monster_house(
    floor: &mut Floor,
    floor_type: u8,
    house_blocked: bool,
    rng: &mut DungeonRng,
) -> RoomFeatures {
    let mut grid = Grid::new(1, 1, GridMode::Full);
    let cell = grid.cell_mut(0, 0);
    set_bounds(cell, 2, 2, 0x36, 0x1E);
    cell.hallway_mark = true;
    for x in 2..0x36 {
        for y in 2..0x1E {
            open_tile(floor, x, y, 0);
        }
    }
    let mut features = RoomFeatures::default();
    generate_monster_house(
        floor,
        &mut grid,
        ONE_ROOM_HOUSE_CHANCE,
        floor_type,
        house_blocked,
        &mut features,
        rng,
    );
    features
}


#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cleanup::{
        finalize_junctions,
        mark_hallway_junctions, resolve_invalid_spawns,
    };
    use super::super::grid::{spawn_fnv1a, tiles_fnv1a};
    
    use super::super::spawns::{EnemySpawn, SpawnCounts, spawn_enemies, spawn_non_enemies};
    use super::super::test_support::unset_spawn_state;

    /// The fallback of `GenerateFloor` on the retail ROM (`floor_stages.py
    /// --force-unreachable --force-enemies 8`, natural seed): after ten
    /// rejected floors, `ResetFloor`, the one-room monster house, the junction
    /// pass and the spawns again. The leader keeps the tile of the last attempt
    /// (`ResetFloor` clears only the stairs).
    #[test]
    fn fallback_floor_matches_the_retail_floor() {
        let mut floor = Floor::new();
        let mut rng = DungeonRng::from_state(1_181_537_947);
        let features = generate_one_room_monster_house(&mut floor, 0, false, &mut rng);
        assert!(features.monster_house);
        assert_eq!(
            (rng.state(), tiles_fnv1a(&floor)),
            (2_763_307_944, 0x673d_0420_e7f1_abe5)
        );
        finalize_junctions(&mut floor);
        assert_eq!(tiles_fnv1a(&floor), 0x673d_0420_e7f1_abe5);

        let mut state = SpawnState {
            leader: (24, 5),
            ..unset_spawn_state()
        };
        let counts = SpawnCounts {
            items: 2,
            traps: 0,
            buried: 0,
        };
        spawn_non_enemies(&mut floor, counts, false, 0, false, &mut state, &mut rng);
        assert_eq!(
            (rng.state(), spawn_fnv1a(&floor)),
            (1_362_725_958, 0xeabf_272b_12b3_e1dc)
        );
        assert_eq!(state.stairs, (35, 27));
        let enemies = EnemySpawn {
            density: 8,
            empty_house: false,
            has_house: true,
            extra: false,
            leader: state.leader,
        };
        spawn_enemies(&mut floor, enemies, &mut rng);
        assert_eq!(
            (rng.state(), spawn_fnv1a(&floor)),
            (2_325_641_190, 0xcc90_5992_3887_ccf4)
        );
        resolve_invalid_spawns(&mut floor);
        mark_hallway_junctions(&mut floor);
        assert_eq!(
            (rng.state(), spawn_fnv1a(&floor), tiles_fnv1a(&floor)),
            (2_325_641_190, 0xcc90_5992_3887_ccf4, 0xdfd7_73eb_48aa_6077)
        );
    }

}
