use super::*;
use crate::rng::DungeonRng;

use super::grid::{
    Dir, Floor, Grid, GridCell, HEIGHT, NO_ROOM, TERRAIN_FLOOR, TERRAIN_TYPE_MASK, WIDTH,
    paint_floor, room_at, room_at_cell_start, terrain_type,
};

/// Largest number of tiles one hallway segment digs (the game's counter).
const MAX_SEGMENT_TILES: usize = 56;

/// Generation step 6 of a standard floor (`ov_0001::0214E824`, which calls
/// `ov_0001::0214E0C4` to dig each hallway). Digs the hallways between cells
/// that step 5 linked, then (unless `skip_extra`) a random pass that links
/// some more pairs of room cells. `xs` and `ys` are the cell boundaries from
/// [`grid_bounds`]. Written from the disassembly; see
/// `docs/re/dungeon-generation.md`.
pub fn create_hallways(
    floor: &mut Floor,
    grid: &mut Grid,
    xs: &[i32],
    ys: &[i32],
    skip_extra: bool,
    rng: &mut DungeonRng,
) {
    let (grid_x, grid_y) = (grid.grid_x, grid.grid_y);
    // Each valid cell takes a copy of its links as the hallways still to dig,
    // after the map edge clears the links that point off the grid.
    for x in 0..grid_x {
        for y in 0..grid_y {
            let cell = grid.cell_mut(x, y);
            if cell.invalid {
                cell.dig_north = false;
                cell.dig_south = false;
                cell.dig_west = false;
                cell.dig_east = false;
                continue;
            }
            if y == 0 {
                cell.north = false;
            }
            if y + 1 >= grid_y {
                cell.south = false;
            }
            if x == 0 {
                cell.west = false;
            }
            if x + 1 >= grid_x {
                cell.east = false;
            }
            cell.dig_north = cell.north;
            cell.dig_south = cell.south;
            cell.dig_west = cell.west;
            cell.dig_east = cell.east;
        }
    }

    for x in 0..grid_x {
        for y in 0..grid_y {
            if grid.cell(x, y).invalid {
                continue;
            }
            let c = *grid.cell(x, y);
            let x0 = anchor_x(&c, rng);
            let y0 = anchor_y(&c, rng);
            if c.dig_north {
                let n = *grid.cell(x, y - 1);
                if !n.invalid {
                    let x1 = anchor_x(&n, rng);
                    dig_hallway(
                        floor,
                        (x0, i32::from(c.start_y)),
                        (x1, i32::from(n.end_y) - 1),
                        true,
                        xs[x],
                        ys[y],
                    );
                }
                grid.cell_mut(x, y).dig_north = false;
                grid.cell_mut(x, y).hallway_mark = true;
                let n = grid.cell_mut(x, y - 1);
                n.dig_south = false;
                n.hallway_mark = true;
            }
            if c.dig_south {
                let s = *grid.cell(x, y + 1);
                if !s.invalid {
                    let x1 = anchor_x(&s, rng);
                    dig_hallway(
                        floor,
                        (x0, i32::from(c.end_y) - 1),
                        (x1, i32::from(s.start_y)),
                        true,
                        xs[x],
                        ys[y + 1] - 1,
                    );
                }
                grid.cell_mut(x, y).dig_south = false;
                grid.cell_mut(x, y).hallway_mark = true;
                let s = grid.cell_mut(x, y + 1);
                s.dig_north = false;
                s.hallway_mark = true;
            }
            if c.dig_west {
                let w = *grid.cell(x - 1, y);
                if !w.invalid {
                    let y1 = anchor_y(&w, rng);
                    dig_hallway(
                        floor,
                        (i32::from(c.start_x), y0),
                        (i32::from(w.start_x) - 1, y1),
                        false,
                        xs[x],
                        ys[y],
                    );
                }
                grid.cell_mut(x, y).dig_west = false;
                grid.cell_mut(x, y).hallway_mark = true;
                let w = grid.cell_mut(x - 1, y);
                w.dig_east = false;
                w.hallway_mark = true;
            }
            if c.dig_east {
                let e = *grid.cell(x + 1, y);
                if !e.invalid {
                    let y1 = anchor_y(&e, rng);
                    dig_hallway(
                        floor,
                        (i32::from(c.end_x) - 1, y0),
                        (i32::from(e.start_x), y1),
                        false,
                        xs[x + 1] - 1,
                        ys[y],
                    );
                }
                grid.cell_mut(x, y).dig_east = false;
                grid.cell_mut(x, y).hallway_mark = true;
                let e = grid.cell_mut(x + 1, y);
                e.dig_west = false;
                e.hallway_mark = true;
            }
        }
    }

    if skip_extra {
        return;
    }
    for x in 0..grid_x {
        for y in 0..grid_y {
            // The game draws once per cell here, before it checks the cell.
            if !rng.outcome(5) {
                continue;
            }
            let c = *grid.cell(x, y);
            if c.invalid || !c.hallway_mark || c.extra_linked || c.flag_09 || !c.has_room {
                continue;
            }
            match rng.int(4) {
                0 => extra_west(floor, grid, x, y),
                1 => extra_north(floor, grid, x, y),
                2 => extra_east(floor, grid, x, y),
                _ => extra_south(floor, grid, x, y),
            }
        }
    }
}

/// Whether a neighbour may take an extra link in step 6 (the checks of
/// `ov_0001::0214E824`'s second part, shared by the four directions).
fn extra_link_allowed(cell: &GridCell) -> bool {
    !cell.invalid && cell.hallway_mark && cell.has_room && !cell.flag_09 && !cell.extra_linked
}


/// The extra link to the west: cell `(x - 1, y)` takes the bounds of both
/// cells (the start column stays, the end moves to this cell's end).
fn extra_west(floor: &mut Floor, grid: &mut Grid, x: usize, y: usize) {
    if x < 1 {
        return;
    }
    let other = *grid.cell(x - 1, y);
    if !extra_link_allowed(&other) {
        return;
    }
    let c = *grid.cell(x, y);
    let room = room_at_cell_start(floor, &c);
    let y0 = i32::from(other.start_y).min(i32::from(c.start_y));
    let y1 = i32::from(other.end_y).max(i32::from(c.end_y));
    paint_floor(
        floor,
        (i32::from(other.start_x), i32::from(c.end_x)),
        (y0, y1),
        room,
    );
    let o = grid.cell_mut(x - 1, y);
    o.end_x = c.end_x;
    o.start_y = y0 as i16;
    o.end_y = y1 as i16;
    o.extra_linked = true;
    let c = grid.cell_mut(x, y);
    c.extra_linked = true;
    c.hallway_mark = false;
    c.extra_mark = true;
}

/// The extra link to the north: cell `(x, y - 1)` takes the bounds of both
/// cells.
fn extra_north(floor: &mut Floor, grid: &mut Grid, x: usize, y: usize) {
    if y < 1 {
        return;
    }
    let other = *grid.cell(x, y - 1);
    if !extra_link_allowed(&other) {
        return;
    }
    let c = *grid.cell(x, y);
    let room = room_at_cell_start(floor, &c);
    let x0 = i32::from(other.start_x).min(i32::from(c.start_x));
    let x1 = i32::from(other.end_x).max(i32::from(c.end_x));
    paint_floor(
        floor,
        (x0, x1),
        (i32::from(other.start_y), i32::from(c.end_y)),
        room,
    );
    let o = grid.cell_mut(x, y - 1);
    o.start_x = x0 as i16;
    o.end_x = x1 as i16;
    o.end_y = c.end_y;
    o.extra_linked = true;
    let c = grid.cell_mut(x, y);
    c.extra_linked = true;
    c.hallway_mark = false;
    c.extra_mark = true;
}

/// The extra link to the east: this cell takes the bounds of both cells.
fn extra_east(floor: &mut Floor, grid: &mut Grid, x: usize, y: usize) {
    if x + 1 >= grid.grid_x {
        return;
    }
    let other = *grid.cell(x + 1, y);
    if !extra_link_allowed(&other) {
        return;
    }
    let c = *grid.cell(x, y);
    let room = room_at_cell_start(floor, &c);
    let y0 = i32::from(c.start_y).min(i32::from(other.start_y));
    let y1 = i32::from(c.end_y).max(i32::from(other.end_y));
    paint_floor(
        floor,
        (i32::from(c.start_x), i32::from(other.end_x)),
        (y0, y1),
        room,
    );
    let c = grid.cell_mut(x, y);
    c.end_x = other.end_x;
    c.start_y = y0 as i16;
    c.end_y = y1 as i16;
    c.extra_linked = true;
    let o = grid.cell_mut(x + 1, y);
    o.extra_linked = true;
    o.hallway_mark = false;
    o.extra_mark = true;
}

/// The extra link to the south: this cell takes the bounds of both cells.
fn extra_south(floor: &mut Floor, grid: &mut Grid, x: usize, y: usize) {
    if y + 1 >= grid.grid_y {
        return;
    }
    let other = *grid.cell(x, y + 1);
    if !extra_link_allowed(&other) {
        return;
    }
    let c = *grid.cell(x, y);
    let room = room_at_cell_start(floor, &c);
    let x0 = i32::from(c.start_x).min(i32::from(other.start_x));
    let x1 = i32::from(c.end_x).max(i32::from(other.end_x));
    paint_floor(
        floor,
        (x0, x1),
        (i32::from(c.start_y), i32::from(other.end_y)),
        room,
    );
    let c = grid.cell_mut(x, y);
    c.start_x = x0 as i16;
    c.end_x = x1 as i16;
    c.end_y = other.end_y;
    c.extra_linked = true;
    let o = grid.cell_mut(x, y + 1);
    o.extra_linked = true;
    o.hallway_mark = false;
    o.extra_mark = true;
}

/// Whether a cell can take a hallway from an unlinked neighbour in step 7:
/// valid, already linked by step 6, and not part of an extra link.
fn can_join(cell: &GridCell) -> bool {
    !cell.invalid && cell.hallway_mark && !cell.extra_linked
}

/// A cell's anchor on the x axis for step 7, and its y axis draw.
/// A cell with a room draws x then y; one without takes its start tile.
fn join_anchor(cell: &GridCell, rng: &mut DungeonRng) -> (i32, i32) {
    if cell.has_room {
        let x = anchor_x(cell, rng);
        (x, anchor_y(cell, rng))
    } else {
        (i32::from(cell.start_x), i32::from(cell.start_y))
    }
}

/// Turns a tile into wall and clears its low spawn markers, as step 7 does to
/// the anchor of a cell that stays unlinked.
fn wall_off(floor: &mut Floor, x: i32, y: i32) {
    if let Some(tile) = floor.tile_mut(x, y) {
        tile.terrain &= !TERRAIN_TYPE_MASK;
        tile.spawn_or_visibility &= !0x7;
    }
}

/// Generation step 7 of a standard floor (`ov_0001::0214DB54`, `EnsureConnectedGrid`
/// in `pmd-red`). Finds valid cells that step 6 left without a hallway and joins
/// each to the first neighbour that has one (north, south, west, east), digging
/// a hallway with the same routine as step 6. A cell that cannot join keeps its
/// place: an anchor loses its tile, and (second pass) a room is erased unless
/// `flag_0f` is set. `xs` and `ys` are the cell boundaries from [`grid_bounds`].
/// Written from the disassembly; see `docs/re/dungeon-generation.md`.
pub fn ensure_connected_grid(
    floor: &mut Floor,
    grid: &mut Grid,
    xs: &[i32],
    ys: &[i32],
    rng: &mut DungeonRng,
) {
    let (grid_x, grid_y) = (grid.grid_x, grid.grid_y);
    for x in 0..grid_x {
        for y in 0..grid_y {
            let c = *grid.cell(x, y);
            if c.invalid || c.extra_mark || c.hallway_mark {
                continue;
            }
            if !c.has_room || c.flag_09 {
                // No room, or a flagged one: the cell's start tile goes back to wall.
                wall_off(floor, i32::from(c.start_x), i32::from(c.start_y));
                continue;
            }
            let x0 = anchor_x(&c, rng);
            let y0 = anchor_y(&c, rng);
            let join = if y > 0 && can_join(grid.cell(x, y - 1)) {
                let n = *grid.cell(x, y - 1);
                let (x1, _) = join_anchor(&n, rng);
                dig_hallway(
                    floor,
                    (x0, i32::from(c.start_y)),
                    (x1, i32::from(n.end_y) - 1),
                    true,
                    xs[x],
                    ys[y],
                );
                Some(Dir::North)
            } else if y + 1 < grid_y && can_join(grid.cell(x, y + 1)) {
                let s = *grid.cell(x, y + 1);
                let (x1, _) = join_anchor(&s, rng);
                dig_hallway(
                    floor,
                    (x0, i32::from(c.end_y) - 1),
                    (x1, i32::from(s.start_y)),
                    true,
                    xs[x],
                    ys[y + 1] - 1,
                );
                Some(Dir::South)
            } else if x > 0 && can_join(grid.cell(x - 1, y)) {
                let w = *grid.cell(x - 1, y);
                let (_, y1) = join_anchor(&w, rng);
                dig_hallway(
                    floor,
                    (i32::from(c.start_x), y0),
                    (i32::from(w.start_x) - 1, y1),
                    false,
                    xs[x],
                    ys[y],
                );
                Some(Dir::West)
            } else if x + 1 < grid_x && can_join(grid.cell(x + 1, y)) {
                let e = *grid.cell(x + 1, y);
                let (_, y1) = join_anchor(&e, rng);
                dig_hallway(
                    floor,
                    (i32::from(c.end_x) - 1, y0),
                    (i32::from(e.start_x), y1),
                    false,
                    xs[x + 1] - 1,
                    ys[y],
                );
                Some(Dir::East)
            } else {
                None
            };
            if let Some(dir) = join {
                let (nx, ny) = grid
                    .neighbour(x, y, dir)
                    .expect("a joinable neighbour is in the grid");
                let cell = grid.cell_mut(x, y);
                cell.hallway_mark = true;
                cell.set_link(dir);
                grid.cell_mut(nx, ny).set_link(dir.opposite());
            }
        }
    }

    // Cells still unlinked lose their room.
    for x in 0..grid_x {
        for y in 0..grid_y {
            let c = *grid.cell(x, y);
            if c.invalid || c.extra_mark || c.hallway_mark || c.flag_0f {
                continue;
            }
            for tx in i32::from(c.start_x)..i32::from(c.end_x) {
                for ty in i32::from(c.start_y)..i32::from(c.end_y) {
                    if let Some(tile) = floor.tile_mut(tx, ty) {
                        tile.terrain &= !TERRAIN_TYPE_MASK;
                        tile.spawn_or_visibility &= !0x7;
                        tile.room = NO_ROOM;
                    }
                }
            }
        }
    }
}

/// Start of a cell's anchor on the x axis: a random point inside the room, or
/// the cell's start when it has no room. Draws only for a room.
fn anchor_x(cell: &GridCell, rng: &mut DungeonRng) -> i32 {
    if cell.has_room {
        rng.range(i32::from(cell.start_x) + 1, i32::from(cell.end_x) - 1)
    } else {
        i32::from(cell.start_x)
    }
}

/// The y counterpart of [`anchor_x`].
fn anchor_y(cell: &GridCell, rng: &mut DungeonRng) -> i32 {
    if cell.has_room {
        rng.range(i32::from(cell.start_y) + 1, i32::from(cell.end_y) - 1)
    } else {
        i32::from(cell.start_y)
    }
}

/// Digs one hallway (`ov_0001::0214E0C4`). With `vertical_first` it goes down
/// the column of `from` to row `ty`, along that row to the column of `to`, then
/// down to `to`. Otherwise it goes along the row of `from` to column `tx`, down
/// that column, then along to `to`. Digging stops early at a floor tile that
/// is not the start point, and the rest of the hallway is left out.
fn dig_hallway(
    floor: &mut Floor,
    from: (i32, i32),
    to: (i32, i32),
    vertical_first: bool,
    tx: i32,
    ty: i32,
) {
    let (x0, y0) = from;
    let (x1, y1) = to;
    // The first segment that stops ends the hallway; `&&` skips the rest.
    let _ = if vertical_first {
        dig_segment(floor, from, (x0, ty), from)
            && dig_segment(floor, (x0, ty), (x1, ty), from)
            && dig_segment(floor, (x1, ty), to, from)
    } else {
        dig_segment(floor, from, (tx, y0), from)
            && dig_segment(floor, (tx, y0), (tx, y1), from)
            && dig_segment(floor, (tx, y1), to, from)
    };
}

/// One straight run of [`dig_hallway`], from `start` to `end` (exclusive of
/// `end`). Returns false when the run stopped on floor, which ends the whole
/// hallway.
fn dig_segment(floor: &mut Floor, start: (i32, i32), end: (i32, i32), origin: (i32, i32)) -> bool {
    let (mut x, mut y) = start;
    let mut dug = 0;
    while (x, y) != end {
        if dug >= MAX_SEGMENT_TILES {
            return false;
        }
        dug += 1;
        let is_floor = floor
            .tile(x, y)
            .is_some_and(|tile| tile.terrain & TERRAIN_TYPE_MASK == TERRAIN_FLOOR);
        if !is_floor {
            if let Some(tile) = floor.tile_mut(x, y) {
                tile.terrain = (tile.terrain & !TERRAIN_TYPE_MASK) | TERRAIN_FLOOR;
            }
        } else if (x, y) != origin {
            return false;
        }
        if x != end.0 {
            x += if x < end.0 { 1 } else { -1 };
        } else {
            y += if y < end.1 { 1 } else { -1 };
        }
    }
    true
}


/// Walk steps `(dx, dy)` by direction number 0, 2, 4, 6 (south, east, north,
/// west) in the table `ov_0001::0214FF30` reads (odd entries, the diagonals,
/// are not used).
const EXTRA_STEPS: [(i32, i32); 4] = [(0, 1), (1, 0), (0, -1), (-1, 0)];


/// Generation step 11 of a standard floor (`ov_0001::0214FF30`,
/// `GenerateExtraHallways` in `pmd-red`): `count` attempts to dig a winding
/// hallway out of a room. An attempt picks a random cell (`DungeonRandInt` on
/// each grid axis); the cell must be valid, hold a room, have a hallway and not
/// be a maze. It draws a point in the room and a direction (south, east, north
/// or west), turned away from the grid edge, walks out of the room and across
/// any floor beyond, and starts digging at the first tile that is not floor,
/// unless that tile is the secondary terrain, the 5 x 5 block around it is not
/// all inside the map, or either side of it is floor. The hallway advances in
/// runs of `DungeonRandInt(3) + 3` tiles and turns left or right (50 %) after
/// each run. Each tile becomes floor unless that completes a 2 x 2 block of
/// floor. It stops at floor beside the path, at a wall flag, near the map edge,
/// or, on the small and medium layouts, when a turn east passes the unused part
/// of the map. Written from the disassembly; see `docs/re/dungeon-generation.md`.
pub fn generate_extra_hallways(
    floor: &mut Floor,
    grid: &Grid,
    mode: GridMode,
    count: i32,
    rng: &mut DungeonRng,
) {
    let (gx, gy) = (grid.grid_x, grid.grid_y);
    let is_floor = |floor: &Floor, x: i32, y: i32| terrain_type(floor, x, y) == TERRAIN_FLOOR;
    let step = |dir: usize, x: i32, y: i32| {
        let (dx, dy) = EXTRA_STEPS[dir / 2];
        (x + dx, y + dy)
    };
    for _ in 0..count {
        let cx = usize::try_from(rng.int(i32::try_from(gx).unwrap_or(i32::MAX))).unwrap_or(0);
        let cy = usize::try_from(rng.int(i32::try_from(gy).unwrap_or(i32::MAX))).unwrap_or(0);
        let cell = *grid.cell(cx, cy);
        if !(cell.has_room && cell.hallway_mark && !cell.invalid && !cell.maze) {
            continue;
        }
        let mut x = rng.range(i32::from(cell.start_x), i32::from(cell.end_x));
        let mut y = rng.range(i32::from(cell.start_y), i32::from(cell.end_y));
        let mut dir = usize::try_from(rng.int(4)).unwrap_or(0) * 2;
        // Turn away from a grid edge; three rounds let a turn cascade.
        for _ in 0..3 {
            if dir == 0 && cy + 1 >= gy {
                dir = 2;
            }
            if dir == 2 && cx + 1 >= gx {
                dir = 4;
            }
            if dir == 4 && cy < 1 {
                dir = 6;
            }
            if dir == 6 && cx < 1 {
                dir = 0;
            }
        }
        let start_room = room_at(floor, x, y);
        while room_at(floor, x, y) == start_room {
            (x, y) = step(dir, x, y);
        }
        while is_floor(floor, x, y) {
            (x, y) = step(dir, x, y);
        }
        if terrain_type(floor, x, y) == 2 {
            continue;
        }
        // The whole 5 x 5 block around the tile must be inside the map.
        if x < 2 || x + 2 >= WIDTH as i32 || y < 2 || y + 2 >= HEIGHT as i32 {
            continue;
        }
        let (sx, sy) = step((dir + 2) & 6, x, y);
        let (tx, ty) = step((dir + 6) & 6, x, y);
        if is_floor(floor, sx, sy) || is_floor(floor, tx, ty) {
            continue;
        }
        let mut left = rng.int(3) + 3;
        while x > 1
            && y > 1
            && x < WIDTH as i32 - 1
            && y < HEIGHT as i32 - 1
            && !is_floor(floor, x, y)
            && floor
                .tile(x, y)
                .is_some_and(|t| t.terrain & TERRAIN_IMPASSABLE_WALL == 0)
        {
            // A 2 x 2 block of floor in any of the four corners blocks the tile.
            let block = |dx: i32, dy: i32| {
                is_floor(floor, x + dx, y)
                    && is_floor(floor, x + dx, y + dy)
                    && is_floor(floor, x, y + dy)
            };
            let blocked = block(1, 1) || block(1, -1) || block(-1, 1) || block(-1, -1);
            if let Some(tile) = floor.tile_mut(x, y).filter(|_| !blocked) {
                tile.terrain = (tile.terrain & !TERRAIN_TYPE_MASK) | TERRAIN_FLOOR;
            }
            let (sx, sy) = step((dir + 2) & 6, x, y);
            let (tx, ty) = step((dir + 6) & 6, x, y);
            if is_floor(floor, sx, sy) || is_floor(floor, tx, ty) {
                break;
            }
            left -= 1;
            if left == 0 {
                left = rng.int(3) + 3;
                dir = if rng.int(100) < 50 { dir + 2 } else { dir + 6 } & 6;
                let past_edge = match mode {
                    GridMode::LeftHalf => x > 0x1F,
                    GridMode::LeftThreeQuarters => x > 0x2F,
                    GridMode::Full => false,
                };
                if past_edge && dir == 2 {
                    break;
                }
            }
            (x, y) = step(dir, x, y);
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use super::super::test_support::{
        ENSURE_SEEDS, FIRST_FLOOR_WALK_STEPS, FORCED_SEEDS, NATURAL_SEED, first_floor_steps,
        floor_before_features,
    };

    /// Step 6 checkpoints from the retail ROM, in the order of
    /// [`NATURAL_SEED`] and [`FORCED_SEEDS`]: the dungeon RNG state at the
    /// entry of step 7 and `tilesFnv1a` (the tile hash of
    /// `floor_stages.py`) at the same point.
    const HALLWAY_RESULTS: [(u32, u64); 4] = [
        (717_111_574, 0x08aa_8f91_334e_3d50),
        (3_678_770_459, 0x6e15_e485_50cd_b376),
        (2_147_750_935, 0xf251_6ef3_4075_0e51),
        (4_249_534_461, 0x3299_603e_f26a_4dfd),
    ];

    #[test]
    fn hallways_match_the_retail_rng_budget_and_tiles() {
        let cases = std::iter::once(NATURAL_SEED).chain(FORCED_SEEDS);
        for (i, (stages, (std7, tiles))) in cases.zip(HALLWAY_RESULTS).enumerate() {
            let (_, _, mut floor, mut grid) = first_floor_steps(stages.grid_y, stages.std3);
            let mut rng = DungeonRng::from_state(stages.std5);
            assign_connections(&mut grid, FIRST_FLOOR_WALK_STEPS, false, &mut rng);
            let (xs, ys) = grid_bounds(4, stages.grid_y);
            create_hallways(&mut floor, &mut grid, &xs, &ys, false, &mut rng);
            assert_eq!(rng.state(), std7, "case {i}, step 7");
            assert_eq!(tiles_fnv1a(&floor), tiles, "case {i}, tiles");
        }
    }

    /// Step 7 checkpoints from the retail ROM, in the order of
    /// [`NATURAL_SEED`] and [`FORCED_SEEDS`]: the dungeon RNG state and
    /// `tilesFnv1a` at the entry of step 8. Only the `0x12345678` floor has an
    /// unlinked cell, so only it draws (4 steps) and digs.
    const ENSURE_RESULTS: [(u32, u64); 4] = [
        (717_111_574, 0x08aa_8f91_334e_3d50),
        (4_001_168_455, 0x6185_0823_cb3c_1bb3),
        (2_147_750_935, 0xf251_6ef3_4075_0e51),
        (4_249_534_461, 0x3299_603e_f26a_4dfd),
    ];

    #[test]
    fn ensure_connected_grid_matches_the_retail_rng_budget_and_tiles() {
        let cases = std::iter::once(NATURAL_SEED).chain(FORCED_SEEDS);
        for (i, (stages, (std8, tiles))) in cases.zip(ENSURE_RESULTS).enumerate() {
            let (_, _, mut floor, mut grid) = first_floor_steps(stages.grid_y, stages.std3);
            let mut rng = DungeonRng::from_state(stages.std5);
            assign_connections(&mut grid, FIRST_FLOOR_WALK_STEPS, false, &mut rng);
            let (xs, ys) = grid_bounds(4, stages.grid_y);
            create_hallways(&mut floor, &mut grid, &xs, &ys, false, &mut rng);
            ensure_connected_grid(&mut floor, &mut grid, &xs, &ys, &mut rng);
            assert_eq!(rng.state(), std8, "case {i}, step 8");
            assert_eq!(tiles_fnv1a(&floor), tiles, "case {i}, tiles");
        }
    }

    #[test]
    fn ensure_connected_grid_matches_more_retail_floors() {
        for (i, &(grid_y, std3, std5, std8, tiles)) in ENSURE_SEEDS.iter().enumerate() {
            let (_, _, mut floor, mut grid) = first_floor_steps(grid_y, std3);
            let mut rng = DungeonRng::from_state(std5);
            assign_connections(&mut grid, FIRST_FLOOR_WALK_STEPS, false, &mut rng);
            let (xs, ys) = grid_bounds(4, grid_y);
            create_hallways(&mut floor, &mut grid, &xs, &ys, false, &mut rng);
            ensure_connected_grid(&mut floor, &mut grid, &xs, &ys, &mut rng);
            assert_eq!(rng.state(), std8, "seed row {i}, step 8");
            assert_eq!(tiles_fnv1a(&floor), tiles, "seed row {i}, tiles");
        }
    }


    /// Step 11 checkpoints from the retail ROM, in the order of
    /// [`NATURAL_SEED`] and [`FORCED_SEEDS`]: the dungeon RNG state and
    /// `tilesFnv1a` at the entry of step 12. The count (floor properties
    /// `+0x13`) is 5 on the first floor. Steps 8 to 10 draw nothing there.
    const EXTRA_HALLWAY_RESULTS: [(u32, u64); 4] = [
        (984_344_710, 0xb6dc_487d_352f_cc8e),
        (1_462_097_070, 0x8aae_f9a4_88cb_299e),
        (764_592_701, 0xf251_6ef3_4075_0e51),
        (1_671_193_971, 0x3299_603e_f26a_4dfd),
    ];


    #[test]
    fn extra_hallways_match_the_retail_rng_budget_and_tiles() {
        let cases = std::iter::once(NATURAL_SEED).chain(FORCED_SEEDS);
        for (i, (stages, (std12, tiles))) in cases.zip(EXTRA_HALLWAY_RESULTS).enumerate() {
            let (mut floor, grid, mut rng) =
                floor_before_features(stages.grid_y, stages.std3, stages.std5);
            generate_extra_hallways(&mut floor, &grid, GridMode::LeftHalf, 5, &mut rng);
            assert_eq!(rng.state(), std12, "case {i}, step 12");
            assert_eq!(tiles_fnv1a(&floor), tiles, "case {i}, tiles");
        }
    }

}
