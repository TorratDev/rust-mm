use super::*;
use crate::rng::DungeonRng;


use super::grid::{Dir, Floor, Grid, paint_floor, set_bounds};

/// Column boundaries of the two-room grid (`GenerateTwoRoomsWithMonsterHouseFloor`'s
/// `xb`), 2 columns.
pub const TWO_ROOMS_XB: [i32; 3] = [2, 0x1C, 0x36];

/// Row boundaries of the two-room grid: one row.
pub const TWO_ROOMS_YB: [i32; 2] = [2, 0x1E];

/// The chance argument case 5 passes to step 10, so the house is always made
/// when the other gates allow it.
pub const TWO_ROOMS_HOUSE_CHANCE: i32 = 999;

/// The first part of `GenerateTwoRoomsWithMonsterHouseFloor` (layout case 5):
/// the 2 × 1 grid and its two rooms, painted by hand. Each room makes four
/// draws (width in `10..23`, height in `16..25`, then x and y) and is room
/// `0` or `1` in order. The rooms are linked by hand. No step 3, 4 or 5 runs
/// (`docs/re/layout-cases-5-9.md`).
#[must_use]
pub fn place_two_rooms(floor: &mut Floor, rng: &mut DungeonRng) -> Grid {
    let mut grid = Grid::new(2, 1, GridMode::Full);
    for room in 0..2u8 {
        let x = usize::from(room);
        let max_w = TWO_ROOMS_XB[x + 1] - TWO_ROOMS_XB[x] - 3;
        let max_h = TWO_ROOMS_YB[1] - TWO_ROOMS_YB[0] - 3;
        let w = rng.range(10, max_w);
        let h = rng.range(16, max_h);
        let left = TWO_ROOMS_XB[x] + 1 + rng.int(max_w - w);
        let top = TWO_ROOMS_YB[0] + 1 + rng.int(max_h - h);
        set_bounds(grid.cell_mut(x, 0), left, top, left + w, top + h);
        paint_floor(floor, (left, left + w), (top, top + h), room);
    }
    grid.connect(0, 0, Dir::East);
    grid
}


#[cfg(test)]
mod tests {
    use super::*;
    use super::super::grid::Dir;
    use super::super::test_support::steps_from;

    #[test]
    fn two_rooms_stay_in_their_columns_and_link_east() {
        let mut floor = Floor::new();
        let mut rng = DungeonRng::new(0x1234_5678);
        let grid = place_two_rooms(&mut floor, &mut rng);
        for x in 0..2 {
            let cell = grid.cell(x, 0);
            assert!(i32::from(cell.start_x) > TWO_ROOMS_XB[x]);
            assert!(i32::from(cell.end_x) <= TWO_ROOMS_XB[x + 1] - 2);
            assert!(i32::from(cell.start_y) > TWO_ROOMS_YB[0]);
            assert!(i32::from(cell.end_y) <= TWO_ROOMS_YB[1] - 2);
        }
        assert!(grid.cell(0, 0).link(Dir::East) && grid.cell(1, 0).link(Dir::West));
    }


    #[test]
    fn two_rooms_make_eight_draws_in_room_order() {
        let seed = 0x1234_5678;
        let mut floor = Floor::new();
        let mut rng = DungeonRng::new(seed);
        let _ = place_two_rooms(&mut floor, &mut rng);
        // Four draws per room (width, height, x, y), eight in all: one RNG step each.
        assert_eq!(rng, steps_from(seed, 8));
    }
}
