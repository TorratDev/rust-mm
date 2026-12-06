use super::*;
use crate::rng::DungeonRng;

use super::grid::{
    Floor, Grid, GridCell, TERRAIN_FLOOR, make_secondary, make_wall, span, terrain_type,
};

/// Terrain flag set on the tiles inside the shop room (step 9).
pub const TERRAIN_SHOP: u16 = 0x20;
/// Terrain flag set on the tiles of the monster house (step 10).
pub const TERRAIN_MONSTER_HOUSE: u16 = 0x40;

/// Floor-wide state that steps 8 to 10 read and write besides the grid: bytes
/// and words in overlay 1's data (`021B458C`...) and the dungeon struct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoomFeatures {
    /// `021B4590`: step 8 made a maze room.
    pub maze: bool,
    /// `021B4594`: the floor has a monster house. Step 10 sets it and step 9
    /// skips the shop when it is set; the other writers are not known yet.
    pub monster_house: bool,
    /// `021B458C`: step 9 made a shop; step 10 then makes no monster house.
    pub shop: bool,
    /// `021B45CC`: the shop's open area as `[x0, y0, x1, y1]`, ends excluded.
    pub shop_rect: [i32; 4],
    /// `021B45C8`: the middle of the shop area, `0xFFFF` twice without a shop.
    pub shop_centre: (u16, u16),
    /// Dungeon `+0xC0E0`: smallest x and y, largest x and y of the shop area.
    pub shop_bounds: [i32; 4],
    /// Dungeon `+0x34AC`: room number of the monster house ([`NO_ROOM`] without one).
    pub monster_house_room: u8,
}

impl Default for RoomFeatures {
    fn default() -> Self {
        Self {
            maze: false,
            monster_house: false,
            shop: false,
            shop_rect: [-1; 4],
            shop_centre: (0xFFFF, 0xFFFF),
            shop_bounds: [0; 4],
            monster_house_room: NO_ROOM,
        }
    }
}

/// Index of the set slot of the shuffled one-hot list of steps 8 and 10: the
/// list starts with a single `true` at index 0, and 64 swaps of two draws of
/// `DungeonRandInt(count)` move it. The index picks among `count` candidates.
fn shuffled_pick(count: usize, rng: &mut DungeonRng) -> usize {
    let cap = i32::try_from(count).unwrap_or(i32::MAX);
    let mut slots = [false; 256];
    slots[0] = true;
    for _ in 0..64 {
        let a = usize::try_from(rng.int(cap)).unwrap_or(0);
        let b = usize::try_from(rng.int(cap)).unwrap_or(0);
        slots.swap(a, b);
    }
    slots.iter().position(|&set| set).expect("one slot is set")
}

/// Cells in column order (x outer, y inner) that pass `test`.
fn candidates(grid: &Grid, test: impl Fn(&GridCell) -> bool) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    for x in 0..grid.grid_x {
        for y in 0..grid.grid_y {
            if test(grid.cell(x, y)) {
                found.push((x, y));
            }
        }
    }
    found
}


/// How a maze turns its paths into wall: plain wall, or, when the maze belongs
/// to a secondary structure (step 13), the secondary terrain on the tiles of
/// the given room (`ov_0001::0214DB18`).
#[derive(Clone, Copy)]
pub(super) enum MazeWall {
    Wall,
    SecondaryIn(u8),
}

impl MazeWall {
    fn build(self, floor: &mut Floor, x: i32, y: i32) {
        make_wall(floor, x, y);
        if let Self::SecondaryIn(room) = self
            && floor.tile(x, y).is_some_and(|t| t.room == room)
        {
            make_secondary(floor, x, y, 0);
        }
    }
}

/// Offsets of a maze step in the order of the direction numbers 0 to 3 (east,
/// north, west, south): two tiles, with the tile between walled.
const MAZE_STEPS: [(i32, i32); 4] = [(2, 0), (0, -2), (-2, 0), (0, 2)];

/// Walls off a path through a room (`ov_0001::0214CAB8`). From `start` it
/// draws a direction (`DungeonRandInt(4)`), turns the tile it stands on into
/// wall, and takes the first of the four directions, from the drawn one on and
/// turning by +1, whose tile two steps away is inside `bounds`
/// (`[x0, y0, x1, y1]`, ends excluded) and still floor. It walls the tile
/// between, moves there and draws again. It ends when no direction works.
fn carve_maze_walls(
    floor: &mut Floor,
    rng: &mut DungeonRng,
    wall: MazeWall,
    start: (i32, i32),
    bounds: [i32; 4],
) {
    let [x0, y0, x1, y1] = bounds;
    let (mut x, mut y) = start;
    loop {
        let first = rng.int(4);
        wall.build(floor, x, y);
        let step = (0..4)
            .map(|turn| MAZE_STEPS[usize::try_from((first + turn) & 3).unwrap_or(0)])
            .find(|&(dx, dy)| {
                let (nx, ny) = (x + dx, y + dy);
                (x0..x1).contains(&nx)
                    && (y0..y1).contains(&ny)
                    && terrain_type(floor, nx, ny) == TERRAIN_FLOOR
            });
        let Some((dx, dy)) = step else { return };
        wall.build(floor, x + dx / 2, y + dy / 2);
        x += dx;
        y += dy;
    }
}

/// Turns the room of `cell` into a maze (`ov_0001::0214CC7C`; its second
/// argument is 0 for [`MazeWall::Wall`], 1 for [`MazeWall::SecondaryIn`]): marks
/// the cell, then starts a wall path from every
/// non-floor tile along a side of the room at every second position (north,
/// east, south, west), and from every floor tile of the room's inner lattice.
pub(super) fn make_maze(
    floor: &mut Floor,
    cell: &mut GridCell,
    features: &mut RoomFeatures,
    wall: MazeWall,
    rng: &mut DungeonRng,
) {
    features.maze = true;
    cell.maze = true;
    let bounds = [
        i32::from(cell.start_x),
        i32::from(cell.start_y),
        i32::from(cell.end_x),
        i32::from(cell.end_y),
    ];
    let [x0, y0, x1, y1] = bounds;
    for x in (x0 + 1..x1 - 1).step_by(2) {
        if terrain_type(floor, x, y0 - 1) != TERRAIN_FLOOR {
            carve_maze_walls(floor, rng, wall, (x, y0 - 1), bounds);
        }
    }
    for y in (y0 + 1..y1 - 1).step_by(2) {
        if terrain_type(floor, x1, y) != TERRAIN_FLOOR {
            carve_maze_walls(floor, rng, wall, (x1, y), bounds);
        }
    }
    for x in (x0 + 1..x1 - 1).step_by(2) {
        if terrain_type(floor, x, y1) != TERRAIN_FLOOR {
            carve_maze_walls(floor, rng, wall, (x, y1), bounds);
        }
    }
    for y in (y0 + 1..y1 - 1).step_by(2) {
        if terrain_type(floor, x0 - 1, y) != TERRAIN_FLOOR {
            carve_maze_walls(floor, rng, wall, (x0 - 1, y), bounds);
        }
    }
    for x in (x0 + 3..x1 - 3).step_by(2) {
        for y in (y0 + 3..y1 - 3).step_by(2) {
            if terrain_type(floor, x, y) == TERRAIN_FLOOR {
                match wall {
                    MazeWall::Wall => make_wall(floor, x - 1, y),
                    MazeWall::SecondaryIn(_) => make_secondary(floor, x - 1, y, 0),
                }
                carve_maze_walls(floor, rng, wall, (x, y), bounds);
            }
        }
    }
}

/// Generation step 8 of a standard floor (`ov_0001::0214CF2C`,
/// `GenerateMazeRoom` in `pmd-red`): with `chance` percent (one draw of
/// `DungeonRandInt(100)`, none when `chance` is 0), and only if
/// `attempt_negative` (dungeon `+0x34B6 < 0`, checked after the draw), turns
/// one room into a maze. The candidates are valid, hallway-linked room cells
/// of odd width and height with no feature yet; a shuffled one-hot list picks
/// one. Returns whether a maze was made. Written from the disassembly; see
/// `docs/re/dungeon-generation.md`.
pub fn generate_maze_room(
    floor: &mut Floor,
    grid: &mut Grid,
    chance: i32,
    attempt_negative: bool,
    features: &mut RoomFeatures,
    rng: &mut DungeonRng,
) -> bool {
    if chance == 0 || !rng.outcome(chance) || !attempt_negative {
        return false;
    }
    let found = candidates(grid, |c| {
        let (w, h) = span(c);
        !c.invalid
            && !c.extra_mark
            && c.hallway_mark
            && c.has_room
            && !c.shop
            && !c.flag_0f
            && !c.monster_house
            && !c.flag_09
            && w & 1 != 0
            && h & 1 != 0
    });
    if found.is_empty() {
        return false;
    }
    let (x, y) = found[shuffled_pick(found.len(), rng)];
    let mut cell = *grid.cell(x, y);
    make_maze(floor, &mut cell, features, MazeWall::Wall, rng);
    *grid.cell_mut(x, y) = cell;
    true
}

/// Generation step 9 of a standard floor (`ov_0001::0214D448`,
/// `GenerateKecleonShop` in `pmd-red`). It always resets the shop centre to
/// `0xFFFF`. Then, unless the floor has a monster house or `floor_type` is 2,
/// and with `chance` percent (one draw), it shuffles two lists of the numbers
/// 0 to 14 (200 swaps each, two draws of `DungeonRandInt(15)` per swap) and
/// scans the pairs (column from the first list, row from the second, both
/// inside the grid) for the first valid, hallway-linked room cell more than 4
/// wide and 3 tall with no maze, `structure` or link marks. That cell
/// becomes the shop: its area (one tile in from the room's start and end, and
/// at least 3 rows tall) gets [`TERRAIN_SHOP`] and loses spawn bits `0x8` and
/// `0x1`, and every room tile gets spawn bit `0x10`. Returns whether a shop
/// was made. Written from the disassembly; see `docs/re/dungeon-generation.md`.
pub fn generate_shop(
    floor: &mut Floor,
    grid: &mut Grid,
    chance: i32,
    floor_type: u8,
    features: &mut RoomFeatures,
    rng: &mut DungeonRng,
) -> bool {
    features.shop_centre = (0xFFFF, 0xFFFF);
    if features.monster_house || floor_type == 2 || chance == 0 || !rng.outcome(chance) {
        return false;
    }
    let mut shuffled = || {
        let mut list: [usize; 15] = std::array::from_fn(|i| i);
        for _ in 0..200 {
            let a = usize::try_from(rng.int(15)).unwrap_or(0);
            let b = usize::try_from(rng.int(15)).unwrap_or(0);
            list.swap(a, b);
        }
        list
    };
    let columns = shuffled();
    let rows = shuffled();
    let fits = |c: &GridCell| {
        let (w, h) = span(c);
        !c.invalid
            && !c.extra_mark
            && !c.extra_linked
            && c.hallway_mark
            && c.has_room
            && !c.flag_09
            && !c.maze
            && !c.structure
            && w.abs() > 4
            && h.abs() > 3
    };
    let found = columns
        .iter()
        .filter(|&&x| x < grid.grid_x)
        .flat_map(|&x| rows.iter().map(move |&y| (x, y)))
        .find(|&(x, y)| y < grid.grid_y && fits(grid.cell(x, y)));
    let Some((x, y)) = found else { return false };

    let cell = grid.cell_mut(x, y);
    features.shop = true;
    cell.shop = true;
    let (x0, y0) = (i32::from(cell.start_x) + 1, i32::from(cell.start_y) + 1);
    let x1 = i32::from(cell.end_x) - 1;
    let mut y1 = i32::from(cell.end_y) - 1;
    if y1 - y0 < 3 {
        y1 = i32::from(cell.end_y);
    }
    features.shop_rect = [x0, y0, x1, y1];
    features.shop_bounds = [0x270F, 0x270F, -0x270F, -0x270F];
    for tx in x0..x1 {
        for ty in y0..y1 {
            if let Some(tile) = floor.tile_mut(tx, ty) {
                tile.terrain |= TERRAIN_SHOP;
                tile.spawn_or_visibility &= !0x9;
            }
            let b = &mut features.shop_bounds;
            b[0] = b[0].min(tx);
            b[1] = b[1].min(ty);
            b[2] = b[2].max(tx);
            b[3] = b[3].max(ty);
        }
    }
    for tx in i32::from(cell.start_x)..i32::from(cell.end_x) {
        for ty in i32::from(cell.start_y)..i32::from(cell.end_y) {
            if let Some(tile) = floor.tile_mut(tx, ty) {
                tile.spawn_or_visibility |= 0x10;
            }
        }
    }
    // Both halves of the centre are `(a + b) / 2` as the game's signed divide
    // computes it; the coordinates are positive.
    let centre = |a: i32, b: i32| u16::try_from((a + b) / 2).unwrap_or(0);
    features.shop_centre = (centre(x0, x1), centre(y0, y1));
    true
}

/// Generation step 10 of a standard floor (`ov_0001::0214D190`,
/// `GenerateMonsterHouse` in `pmd-red`): with `chance` percent (one draw, none
/// when `chance` is 0), and only if no shop was made, `house_blocked` is false
/// (dungeon `+0x678 == 0`) and `floor_type` is 0, turns one room into a
/// monster house. The candidates are valid, hallway-linked room cells with no
/// shop, maze or link marks; a shuffled one-hot list picks one, as in step 8.
/// The cell gets `monster_house`, its tiles [`TERRAIN_MONSTER_HOUSE`], and the
/// room number goes to [`RoomFeatures::monster_house_room`]. Returns whether a
/// house was made. Written from the disassembly; see
/// `docs/re/dungeon-generation.md`.
pub fn generate_monster_house(
    floor: &mut Floor,
    grid: &mut Grid,
    chance: i32,
    floor_type: u8,
    house_blocked: bool,
    features: &mut RoomFeatures,
    rng: &mut DungeonRng,
) -> bool {
    if chance == 0 || !rng.outcome(chance) || features.shop || house_blocked || floor_type != 0 {
        return false;
    }
    let found = candidates(grid, |c| {
        !c.invalid
            && !c.extra_mark
            && c.hallway_mark
            && c.has_room
            && !c.shop
            && !c.flag_0f
            && !c.maze
            && !c.flag_09
    });
    if found.is_empty() {
        return false;
    }
    let (x, y) = found[shuffled_pick(found.len(), rng)];
    let cell = grid.cell_mut(x, y);
    features.monster_house = true;
    cell.monster_house = true;
    for tx in i32::from(cell.start_x)..i32::from(cell.end_x) {
        for ty in i32::from(cell.start_y)..i32::from(cell.end_y) {
            if let Some(tile) = floor.tile_mut(tx, ty) {
                tile.terrain |= TERRAIN_MONSTER_HOUSE;
                features.monster_house_room = tile.room;
            }
        }
    }
    true
}


#[cfg(test)]
#[path = "features_tests.rs"]
mod golden_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::test_support::{FORCED_SEEDS, NATURAL_SEED, floor_before_features};

    #[test]
    fn features_with_zero_chance_draw_nothing() {
        for stages in std::iter::once(NATURAL_SEED).chain(FORCED_SEEDS) {
            let (mut floor, mut grid, mut rng) =
                floor_before_features(stages.grid_y, stages.std3, stages.std5);
            let (before, tiles) = (rng.state(), tiles_fnv1a(&floor));
            let mut features = RoomFeatures::default();
            assert!(!generate_maze_room(
                &mut floor,
                &mut grid,
                0,
                true,
                &mut features,
                &mut rng
            ));
            assert!(!generate_shop(
                &mut floor,
                &mut grid,
                0,
                0,
                &mut features,
                &mut rng
            ));
            assert!(!generate_monster_house(
                &mut floor,
                &mut grid,
                0,
                0,
                false,
                &mut features,
                &mut rng
            ));
            assert_eq!(rng.state(), before);
            assert_eq!(tiles_fnv1a(&floor), tiles);
            assert_eq!(features, RoomFeatures::default());
        }
    }

    /// Gates the retail floors cannot reach (read from the disassembly): a
    /// closed maze gate still costs the chance draw; a monster house already
    /// on the floor, or floor type 2, stops the shop before any draw; a shop,
    /// a blocked house or another floor type stops the house after its draw.
    #[test]
    fn feature_gates_cost_the_documented_draws() {
        let stages = NATURAL_SEED;
        let setup = || floor_before_features(stages.grid_y, stages.std3, stages.std5);
        let one_draw = {
            let mut rng = DungeonRng::from_state(setup().2.state());
            rng.int(100);
            rng.state()
        };
        let start = setup().2.state();

        let (mut floor, mut grid, mut rng) = setup();
        let mut f = RoomFeatures::default();
        assert!(!generate_maze_room(
            &mut floor, &mut grid, 100, false, &mut f, &mut rng
        ));
        assert_eq!(rng.state(), one_draw);

        let (mut floor, mut grid, mut rng) = setup();
        let mut f = RoomFeatures {
            monster_house: true,
            ..RoomFeatures::default()
        };
        assert!(!generate_shop(
            &mut floor, &mut grid, 100, 0, &mut f, &mut rng
        ));
        assert_eq!(rng.state(), start);
        let mut f = RoomFeatures::default();
        assert!(!generate_shop(
            &mut floor, &mut grid, 100, 2, &mut f, &mut rng
        ));
        assert_eq!(rng.state(), start);

        for (shop, blocked, floor_type) in [(true, false, 0), (false, true, 0), (false, false, 1)] {
            let (mut floor, mut grid, mut rng) = setup();
            let mut f = RoomFeatures {
                shop,
                ..RoomFeatures::default()
            };
            assert!(!generate_monster_house(
                &mut floor, &mut grid, 100, floor_type, blocked, &mut f, &mut rng
            ));
            assert_eq!(rng.state(), one_draw);
        }
    }

}
