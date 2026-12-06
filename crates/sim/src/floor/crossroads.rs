use super::*;
use crate::rng::DungeonRng;

use super::grid::{Dir, Floor, Grid, place_flagged_cells};

/// Column boundaries of the crossroads grid (`GenerateCrossroadsFloor`'s `xb`),
/// 5 columns.
pub const CROSSROADS_XB: [i32; 6] = [0, 11, 22, 33, 44, 56];

/// Row boundaries of the crossroads grid, 4 rows.
pub const CROSSROADS_YB: [i32; 5] = [1, 9, 16, 23, 31];


/// The first part of `GenerateCrossroadsFloor` (layout case 4): the 5 × 4
/// grid, its four invalid corners, the 6 inner anchors, the 10 border rooms
/// and the 34 link bytes set by hand (`docs/re/layout-cases-4-6-7.md`). No
/// connection step runs before the links.
#[must_use]
pub fn place_crossroads_rooms(floor: &mut Floor, rng: &mut DungeonRng) -> Grid {
    const GRID_X: usize = 5;
    const GRID_Y: usize = 4;
    let mut grid = Grid::new(GRID_X, GRID_Y, GridMode::Full);
    for (x, y) in [
        (0, 0),
        (GRID_X - 1, 0),
        (0, GRID_Y - 1),
        (GRID_X - 1, GRID_Y - 1),
    ] {
        grid.cell_mut(x, y).invalid = true;
    }
    for x in 1..GRID_X - 1 {
        for y in 1..GRID_Y - 1 {
            grid.cell_mut(x, y).has_room = false;
        }
    }
    place_flagged_cells(floor, &mut grid, &CROSSROADS_XB, &CROSSROADS_YB, rng);

    // Inner columns link vertically; the two middle rows link horizontally.
    for x in 1..GRID_X - 1 {
        for y in 0..GRID_Y - 1 {
            grid.cell_mut(x, y).set_link(Dir::South);
            grid.cell_mut(x, y + 1).set_link(Dir::North);
        }
    }
    for y in 1..GRID_Y - 1 {
        for x in 0..GRID_X - 1 {
            grid.cell_mut(x, y).set_link(Dir::East);
            grid.cell_mut(x + 1, y).set_link(Dir::West);
        }
    }
    grid
}


#[cfg(test)]
mod tests {
    use super::*;
    
    use super::super::test_support::steps_from;

    #[test]
    fn crossroads_roles_and_links() {
        let mut floor = Floor::new();
        let mut rng = DungeonRng::new(0x1234_5678);
        let grid = place_crossroads_rooms(&mut floor, &mut rng);
        let corners = [(0, 0), (4, 0), (0, 3), (4, 3)];
        let (mut rooms, mut anchors, mut links) = (0, 0, 0);
        for y in 0..4 {
            for x in 0..5 {
                let cell = grid.cell(x, y);
                assert_eq!(cell.invalid, corners.contains(&(x, y)), "({x}, {y})");
                if cell.invalid {
                    continue;
                }
                if cell.has_room {
                    rooms += 1;
                } else {
                    anchors += 1;
                    assert!((1..=3).contains(&x) && (1..=2).contains(&y), "({x}, {y})");
                }
                links += cell.link_count();
            }
        }
        assert_eq!((rooms, anchors), (10, 6));
        assert_eq!(links, 34);
    }

    #[test]
    fn crossroads_makes_48_draws() {
        let seed = 0x1234_5678;
        let mut floor = Floor::new();
        let mut rng = DungeonRng::new(seed);
        let _grid = place_crossroads_rooms(&mut floor, &mut rng);
        // 6 anchors of 2 draws, 10 rooms of 3 or 4 draws: the height draw of
        // the middle rows' rooms is Range(4, 4), which draws nothing.
        assert_eq!(rng, steps_from(seed, 48));
    }

}
