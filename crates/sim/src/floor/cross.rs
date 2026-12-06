use super::*;
use super::grid::{Dir, Grid};

/// Column boundaries of the cross grid (`GenerateCrossFloor`), 3 columns.
pub const CROSS_XB: [i32; 4] = [11, 22, 33, 44];

/// Row boundaries of the cross grid, 3 rows.
pub const CROSS_YB: [i32; 4] = [2, 11, 20, 30];


/// The 3 × 3 grid of layout case 7 before its rooms are placed: the four
/// corners are invalid and every other cell holds a room.
#[must_use]
pub fn cross_grid() -> Grid {
    let mut grid = Grid::new(3, 3, GridMode::Full);
    for (x, y) in [(0, 0), (2, 0), (0, 2), (2, 2)] {
        grid.cell_mut(x, y).invalid = true;
    }
    grid
}

/// The 8 link bytes of layout case 7, set by hand after its rooms are placed.
/// They join the centre cell to its four neighbours; each link is set on both
/// cells. The middle column adds the top and bottom links, and the middle row
/// the left and right links.
pub fn link_cross(grid: &mut Grid) {
    const LINKS: [(usize, usize, Dir); 8] = [
        (0, 1, Dir::East),
        (1, 1, Dir::West),
        (1, 1, Dir::East),
        (2, 1, Dir::West),
        (1, 0, Dir::South),
        (1, 1, Dir::North),
        (1, 1, Dir::South),
        (1, 2, Dir::North),
    ];
    for (x, y, dir) in LINKS {
        grid.cell_mut(x, y).set_link(dir);
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    

    #[test]
    fn cross_grid_has_five_rooms_and_eight_links() {
        let mut grid = cross_grid();
        link_cross(&mut grid);
        let corners = [(0, 0), (2, 0), (0, 2), (2, 2)];
        let mut rooms = 0;
        let mut total = 0;
        for y in 0..3 {
            for x in 0..3 {
                let cell = grid.cell(x, y);
                assert_eq!(cell.invalid, corners.contains(&(x, y)));
                if !cell.invalid && cell.has_room {
                    rooms += 1;
                }
                total += cell.link_count();
            }
        }
        assert_eq!((rooms, total), (5, 8));
        assert_eq!(grid.cell(1, 1).link_count(), 4);
    }

}
