use super::*;
use crate::rng::DungeonRng;

use super::grid::{Dir, Floor, Grid, open_tile, set_bounds};

/// Generation step 3 of a standard floor (`ov_0001::0214FB4C`): decides which
/// valid cells hold a room. Returns the number of rooms the first pass marked.
///
/// The target is `-room_density` rooms when the density is negative, else
/// `room_density` plus 0 to 2. A list of that many "room" slots, padded to 256,
/// is shuffled with 64 random swaps among the first `grid_x * grid_y` entries;
/// valid cells then take slots in column order. With an odd grid width, the
/// cell at row 1 of the middle column never holds a room (it still counts).
/// When fewer than two rooms result, valid cells are visited again in column
/// order, each becoming a room with a 60 % chance, until one does (at most 200
/// passes).
pub fn assign_rooms(grid: &mut Grid, room_density: i8, rng: &mut DungeonRng) -> usize {
    let bonus = rng.int(3);
    let target = if room_density < 0 {
        -i32::from(room_density)
    } else {
        i32::from(room_density) + bonus
    };
    let mut slots = [false; 256];
    for slot in slots.iter_mut().take(usize::try_from(target).unwrap_or(0)) {
        *slot = true;
    }
    let cells = i32::try_from(grid.grid_x * grid.grid_y).unwrap_or(i32::MAX);
    for _ in 0..64 {
        let a = usize::try_from(rng.int(cells)).unwrap_or(0);
        let b = usize::try_from(rng.int(cells)).unwrap_or(0);
        slots.swap(a, b);
    }

    let middle = (grid.grid_x.saturating_sub(1)) / 2;
    let mut rooms = 0;
    let mut next_slot = 0;
    for x in 0..grid.grid_x {
        for y in 0..grid.grid_y {
            let odd_width = grid.grid_x % 2 == 1;
            let cell = grid.cell_mut(x, y);
            if cell.invalid {
                continue;
            }
            cell.has_room = slots[next_slot];
            if cell.has_room {
                rooms += 1;
                if odd_width && x == middle && y == 1 {
                    cell.has_room = false;
                }
            }
            next_slot += 1;
        }
    }

    if rooms < 2 {
        'passes: for _ in 0..200 {
            for x in 0..grid.grid_x {
                for y in 0..grid.grid_y {
                    if !grid.cell(x, y).invalid && rng.outcome(60) {
                        grid.cell_mut(x, y).has_room = true;
                        break 'passes;
                    }
                }
            }
        }
    }
    rooms
}

/// Generation step 4 of a standard floor (`ov_0001::0214F7A8`): places a room
/// in every valid cell marked as holding one, and a hallway anchor in every
/// other valid cell. Cells are visited row by row. `xs` and `ys` are the cell
/// boundaries from [`grid_bounds`]; `props_0d` is floor-properties byte
/// `+0x0D` and `props_0c_set` whether floor-properties byte `+0x0C` is
/// non-zero (the game clears that one after the first generation attempt).
///
/// Inside a cell, the usable area starts 2 tiles in and is 4 tiles narrower
/// and 3 tiles shorter than the cell. A room is 5 or more tiles wide and 4 or
/// more tall, rounded up to an odd size when that still fits, and at most
/// 3 / 2 as long as it is wide either way; its tiles become floor numbered with
/// the room's index (rooms count from 0 in visiting order). An anchor is a
/// single floor tile, kept 2 tiles (1 at the map's top and left edges) from
/// the area's start and 4 tiles (2 at the bottom and right edges) from its end.
///
/// # Panics
/// If `xs` or `ys` is shorter than the grid needs.
pub fn place_rooms(
    floor: &mut Floor,
    grid: &mut Grid,
    xs: &[i32],
    ys: &[i32],
    props_0d: u8,
    props_0c_set: bool,
    rng: &mut DungeonRng,
) {
    let (grid_x, grid_y) = (grid.grid_x, grid.grid_y);
    let mut room_index: u8 = 0;
    floor.rooms.clear();
    for y in 0..grid_y {
        for x in 0..grid_x {
            let cell = *grid.cell(x, y);
            if cell.invalid {
                continue;
            }
            let (left, top) = (xs[x] + 2, ys[y] + 2);
            let width = xs[x + 1] - xs[x] - 4;
            let height = ys[y + 1] - ys[y] - 3;
            if !cell.has_room {
                let margin_left = if x == 0 { 1 } else { 2 };
                let margin_top = if y == 0 { 1 } else { 2 };
                let margin_right = if x == grid_x - 1 { 2 } else { 4 };
                let margin_bottom = if y == grid_y - 1 { 2 } else { 4 };
                let ax = rng.range(left + margin_left, left + width - margin_right);
                let ay = rng.range(top + margin_top, top + height - margin_bottom);
                set_bounds(grid.cell_mut(x, y), ax, ay, ax + 1, ay + 1);
                open_tile(floor, ax, ay, ANCHOR_ROOM);
                continue;
            }

            let mut room_w = rng.range(5, width);
            let mut room_h = rng.range(4, height);
            if room_w | 1 < width {
                room_w |= 1;
            }
            if room_h | 1 < height {
                room_h |= 1;
            }
            room_w = room_w.min(room_h * 3 / 2);
            room_h = room_h.min(room_w * 3 / 2);
            let start_x = left + rng.int(width - room_w);
            let start_y = top + rng.int(height - room_h);
            let (end_x, end_y) = (start_x + room_w, start_y + room_h);
            set_bounds(grid.cell_mut(x, y), start_x, start_y, end_x, end_y);
            for tx in start_x..end_x {
                for ty in start_y..end_y {
                    open_tile(floor, tx, ty, room_index);
                }
            }

            let mut flag_b = rng.int(100) < 80 && props_0c_set;
            let mut flag_a = props_0d & 0x4 != 0;
            if flag_a && flag_b {
                if rng.int(100) < 50 {
                    flag_a = false;
                } else {
                    flag_b = false;
                }
            }
            let cell = grid.cell_mut(x, y);
            cell.imperfect |= flag_a;
            cell.structure |= flag_b;
            room_index = room_index.wrapping_add(1);
        }
    }
}

/// Generation step 5 of a standard floor (`ov_0001::0214F6A0`, which calls
/// `ov_0001::0214F224`): links the valid cells into connected paths. Draws a
/// random start cell (`x` from `grid_x`, then `y` from `grid_y`) and walks from
/// it for `walk_steps` steps (floor-properties byte `+0x05`), then, unless
/// `skip_dead_ends` (byte `+0x0B` non-zero), links every dead end. Written from
/// the disassembly; see `docs/re/dungeon-generation.md`.
pub fn assign_connections(
    grid: &mut Grid,
    walk_steps: u8,
    skip_dead_ends: bool,
    rng: &mut DungeonRng,
) {
    let x = rng.int(i32::try_from(grid.grid_x).unwrap_or(i32::MAX));
    let y = rng.int(i32::try_from(grid.grid_y).unwrap_or(i32::MAX));
    let start = (
        usize::try_from(x).unwrap_or(0),
        usize::try_from(y).unwrap_or(0),
    );
    connect_from(grid, start, walk_steps, skip_dead_ends, rng);
}

/// `ov_0001::0214F224`: [`assign_connections`] from a given start cell.
pub fn connect_from(
    grid: &mut Grid,
    start: (usize, usize),
    walk_steps: u8,
    skip_dead_ends: bool,
    rng: &mut DungeonRng,
) {
    walk(grid, start, walk_steps, rng);
    if !skip_dead_ends {
        fill_dead_ends(grid, rng);
    }
}

/// The walk of step 5. Each step draws `DungeonRandInt(8)` and then
/// `DungeonRandInt(4)`; the new direction is used when the first draw is below
/// 4 (half the steps). The walker turns clockwise while the way is blocked by
/// the grid edge, then links to the cell it moves to. An invalid cell in that
/// direction ends the step without a move and without a turn.
pub(super) fn walk(grid: &mut Grid, start: (usize, usize), steps: u8, rng: &mut DungeonRng) {
    let (mut x, mut y) = start;
    let mut dir = Dir::from_index(rng.int(4));
    for _ in 0..steps {
        let turn = rng.int(8) < 4;
        let drawn = Dir::from_index(rng.int(4));
        if turn {
            dir = drawn;
        }
        // Four blocked sides at most; the game loops forever on a cell with
        // none. The grids the draw produces always have a usable neighbour.
        for _ in 0..4 {
            if let Some((nx, ny)) = grid.neighbour(x, y, dir) {
                if !grid.cell(nx, ny).invalid {
                    grid.connect(x, y, dir);
                    (x, y) = (nx, ny);
                }
                break;
            }
            dir = dir.next();
        }
    }
}

/// The dead-end pass of step 5. Passes run over the grid, column by column,
/// until one adds no link. A valid cell with no room and exactly one link
/// gets one more: from a random direction it tries up to eight directions
/// (turning clockwise) for one that is in the grid and not linked yet, then
/// links it only if the cell east of it is valid. Blue reads that east cell
/// for all four directions, not the one it links to; the port keeps that.
fn fill_dead_ends(grid: &mut Grid, rng: &mut DungeonRng) {
    loop {
        let mut changed = false;
        for x in 0..grid.grid_x {
            for y in 0..grid.grid_y {
                let cell = *grid.cell(x, y);
                if cell.invalid || cell.has_room || cell.link_count() != 1 {
                    continue;
                }
                let mut dir = Dir::from_index(rng.int(4));
                let mut found = None;
                for _ in 0..8 {
                    let open = grid.neighbour(x, y, dir).is_some() && !cell.link(dir);
                    if open {
                        found = Some(dir);
                        break;
                    }
                    dir = dir.next();
                }
                if let Some(dir) = found
                    && !grid.east_neighbour_invalid(x, y)
                {
                    grid.connect(x, y, dir);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use super::super::test_support::{
        FIRST_FLOOR_WALK_STEPS, FORCED_SEEDS, NATURAL_SEED, STEP6_ENTRY, first_floor_steps,
    };

    #[test]
    fn standard_steps_match_the_retail_rng_budget() {
        for (i, stages) in std::iter::once(NATURAL_SEED)
            .chain(FORCED_SEEDS)
            .enumerate()
        {
            let (after_std3, after_std4, _, _) = first_floor_steps(stages.grid_y, stages.std3);
            assert_eq!(after_std3, stages.std4, "case {i}, step 3");
            assert_eq!(after_std4, stages.std5, "case {i}, step 4");
        }
    }


    #[test]
    fn connections_match_the_retail_rng_budget() {
        for (i, (stages, std6)) in std::iter::once(NATURAL_SEED)
            .chain(FORCED_SEEDS)
            .zip(STEP6_ENTRY)
            .enumerate()
        {
            let (_, _, _, mut grid) = first_floor_steps(stages.grid_y, stages.std3);
            let mut rng = DungeonRng::from_state(stages.std5);
            assign_connections(&mut grid, FIRST_FLOOR_WALK_STEPS, false, &mut rng);
            assert_eq!(rng.state(), std6, "case {i}, step 6 entry");
        }
    }


    #[test]
    fn connections_are_symmetric_and_leave_invalid_cells_once() {
        for stages in std::iter::once(NATURAL_SEED).chain(FORCED_SEEDS) {
            let (_, _, _, mut grid) = first_floor_steps(stages.grid_y, stages.std3);
            let mut rng = DungeonRng::from_state(stages.std5);
            assign_connections(&mut grid, FIRST_FLOOR_WALK_STEPS, false, &mut rng);
            for x in 0..grid.width() {
                for y in 0..grid.height() {
                    let cell = *grid.cell(x, y);
                    // The start cell is drawn over the whole grid, so an invalid
                    // one can link out once; the walk never enters one.
                    if cell.invalid {
                        assert!(cell.link_count() <= 1, "({x}, {y})");
                    }
                    for dir in [Dir::East, Dir::North, Dir::West, Dir::South] {
                        if !cell.link(dir) {
                            continue;
                        }
                        let (nx, ny) = grid.neighbour(x, y, dir).expect("link leaves the grid");
                        let other = *grid.cell(nx, ny);
                        assert!(other.link(dir.opposite()), "({x}, {y}) {dir:?}");
                    }
                }
            }
        }
    }


    #[test]
    fn rooms_and_anchors_are_open_floor_inside_their_cells() {
        let (_, _, floor, grid) = first_floor_steps(2, NATURAL_SEED.std3);
        let (xs, ys) = grid_bounds(4, 2);
        let mut rooms = 0;
        for x in 0..grid.width() {
            for y in 0..grid.height() {
                let cell = grid.cell(x, y);
                if cell.invalid {
                    continue;
                }
                let (sx, sy) = (i32::from(cell.start_x), i32::from(cell.start_y));
                let (ex, ey) = (i32::from(cell.end_x), i32::from(cell.end_y));
                assert!(xs[x] < sx && ex < xs[x + 1] && ys[y] < sy && ey < ys[y + 1]);
                if cell.has_room {
                    rooms += 1;
                    assert!(ex - sx >= 5 && ey - sy >= 4, "({x}, {y})");
                } else {
                    assert_eq!((ex - sx, ey - sy), (1, 1));
                }
                let room = floor.tile(sx, sy).unwrap().room;
                assert_eq!(room == ANCHOR_ROOM, !cell.has_room);
                for tx in sx..ex {
                    for ty in sy..ey {
                        let tile = floor.tile(tx, ty).unwrap();
                        assert_eq!(tile.terrain & TERRAIN_TYPE_MASK, TERRAIN_FLOOR);
                        assert_eq!(tile.room, room);
                    }
                }
            }
        }
        // 17 RNG steps in step 4: three rooms (5 each) and one anchor (2).
        assert_eq!(rooms, 3);
    }

    #[test]
    fn too_few_rooms_forces_one() {
        // A density of -1 asks for exactly one room, so the fallback adds one.
        let mut grid = Grid::new(3, 3, GridMode::Full);
        let mut rng = DungeonRng::new(0x1234_5678);
        let first_pass = assign_rooms(&mut grid, -1, &mut rng);
        let rooms = grid.cells.iter().filter(|c| c.has_room).count();
        assert!(first_pass < 2);
        assert!(rooms >= 1 && rooms <= first_pass + 1, "{rooms}");
    }

}
