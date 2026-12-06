use super::grid::{Dir, Floor, Grid, paint_floor, room_at_cell_start, set_bounds};

/// Column boundaries of the beetle grid (`GenerateBeetleFloor`'s `xb`),
/// 3 columns.
pub const BEETLE_XB: [i32; 4] = [5, 15, 35, 50];

/// Row boundaries of the beetle grid, 3 rows.
pub const BEETLE_YB: [i32; 4] = [2, 11, 20, 30];

/// The 12 link bytes of layout case 9, set by hand after its rooms are
/// placed: in each row, the cells join east to west (both sides of each
/// pair).
pub fn link_beetle(grid: &mut Grid) {
    for y in 0..3 {
        grid.connect(0, y, Dir::East);
        grid.connect(1, y, Dir::East);
    }
}

/// `ov_0001::02150CA8` (unnamed in Blue), used twice by layout case 9: cell
/// `(x, y)` takes the bounds of itself and the cell `dy` rows below it, and
/// the tiles of that rectangle become floor of the room of `(x, y)`'s start
/// tile. The lower cell gets its hallway mark cleared and its extra mark set.
/// Uses no randomness. The two calls on the middle column make one tall room.
pub fn merge_cells_down(floor: &mut Floor, grid: &mut Grid, x: usize, y: usize, dy: usize) {
    let a = *grid.cell(x, y);
    let b = *grid.cell(x, y + dy);
    let room = room_at_cell_start(floor, &a);
    let x0 = i32::from(a.start_x).min(i32::from(b.start_x));
    let x1 = i32::from(a.end_x).max(i32::from(b.end_x));
    let (y0, y1) = (i32::from(a.start_y), i32::from(b.end_y));
    paint_floor(floor, (x0, x1), (y0, y1), room);
    let top = grid.cell_mut(x, y);
    set_bounds(top, x0, y0, x1, y1);
    top.extra_linked = true;
    let bottom = grid.cell_mut(x, y + dy);
    bottom.extra_linked = true;
    bottom.hallway_mark = false;
    bottom.extra_mark = true;
}


#[cfg(test)]
mod tests {
    use super::*;
    use super::super::grid::{Dir, GridMode};

    #[test]
    fn beetle_links_join_each_row_as_twelve_bytes() {
        let mut grid = Grid::new(3, 3, GridMode::Full);
        link_beetle(&mut grid);
        let mut total = 0;
        for y in 0..3 {
            assert!(grid.cell(0, y).link(Dir::East) && grid.cell(1, y).link(Dir::West));
            assert!(grid.cell(1, y).link(Dir::East) && grid.cell(2, y).link(Dir::West));
            total += (0..3).map(|x| grid.cell(x, y).link_count()).sum::<usize>();
        }
        assert_eq!(total, 12);
    }

}
