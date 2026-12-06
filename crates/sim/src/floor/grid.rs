use super::cleanup::TERRAIN_JUNCTION;
use serde::{Deserialize, Serialize};

use crate::rng::DungeonRng;

/// Map width in tiles.
pub const WIDTH: usize = 56;
/// Map height in tiles.
pub const HEIGHT: usize = 32;

/// Terrain flag: impassable wall (the map border is always one).
pub const TERRAIN_IMPASSABLE_WALL: u16 = 0x10;
/// Mask of the terrain type in [`Tile::terrain`].
pub const TERRAIN_TYPE_MASK: u16 = 0x3;
/// Terrain type of open ground (rooms and hallways).
pub const TERRAIN_FLOOR: u16 = 0x1;
/// Room number of a tile outside every room.
pub const NO_ROOM: u8 = 0xFF;
/// Room number of a hallway anchor: the single open tile that stands in for a
/// grid cell without a room, for hallways to connect to.
pub const ANCHOR_ROOM: u8 = 0xFE;

/// One map tile. Entity links (the monster and object on the tile) live
/// elsewhere in the simulation and are not part of the tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tile {
    /// Terrain type and flags (bits 0-1 terrain type, `0x10` impassable wall, ...).
    pub terrain: u16,
    /// Spawn markers during generation, visibility afterwards.
    pub spawn_or_visibility: u16,
    /// Graphics variant; cosmetic, chosen with the global RNG.
    pub graphics_variant: u8,
    /// Room index, or [`NO_ROOM`].
    pub room: u8,
    /// Per crossable-terrain kind, one bit per direction a Pokemon may move to.
    pub walkable_neighbors: [u8; 4],
    /// Purpose not known yet; cleared on reset.
    pub unk_e: u16,
}

impl Tile {
    /// A cleared tile, as the game resets it before generating a floor.
    pub const EMPTY: Self = Self {
        terrain: 0,
        spawn_or_visibility: 0,
        graphics_variant: 0,
        room: NO_ROOM,
        walkable_neighbors: [0; 4],
        unk_e: 0,
    };
}

/// One room's record (`docs/re/visibility.md`, "Claims": room record, dungeon `+0xE264`, 0x1C
/// bytes each). `(x0, y0)` is the room's first floor tile and `(x1, y1)` is one past its last,
/// so the end is exclusive. Built at floor entry from the final tiles (`ov_0001::02147EB4`, see
/// [`crate::visibility::enter_floor`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    /// `+1`: the room has been entered (the revealed byte, 1 when set).
    pub revealed: bool,
}

/// A floor map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Floor {
    pub(super) tiles: Vec<Tile>,
    /// The room table, indexed by a tile's room number. Built at floor entry by
    /// [`crate::visibility::enter_floor`], not by [`place_rooms`].
    pub(crate) rooms: Vec<Room>,
    /// Stairs position, if placed.
    pub stairs: Option<(i16, i16)>,
    /// Shop centre (`pair_c`, `021B45C8`) set by floor generation when a shop was made.
    pub shop_centre: Option<(i16, i16)>,
}

impl Default for Floor {
    fn default() -> Self {
        Self::new()
    }
}

impl Floor {
    /// A reset floor: every tile cleared, the outermost ring of tiles marked as
    /// impassable wall, no stairs. This is the state generation starts from.
    #[must_use]
    pub fn new() -> Self {
        let mut floor = Self {
            tiles: vec![Tile::EMPTY; WIDTH * HEIGHT],
            rooms: Vec::new(),
            stairs: None,
            shop_centre: None,
        };
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                if x == 0 || y == 0 || x == WIDTH - 1 || y == HEIGHT - 1 {
                    floor.tiles[y * WIDTH + x].terrain |= TERRAIN_IMPASSABLE_WALL;
                }
            }
        }
        floor
    }

    /// The tile at `(x, y)`, or `None` outside the map.
    #[must_use]
    pub fn tile(&self, x: i32, y: i32) -> Option<&Tile> {
        Self::index(x, y).map(|i| &self.tiles[i])
    }

    /// Mutable access to the tile at `(x, y)`, or `None` outside the map.
    pub fn tile_mut(&mut self, x: i32, y: i32) -> Option<&mut Tile> {
        Self::index(x, y).map(|i| &mut self.tiles[i])
    }

    /// The room table (see [`Room`]).
    #[must_use]
    pub fn rooms(&self) -> &[Room] {
        &self.rooms
    }

    /// Room `index` of the table, or `None` (a corridor tile holds [`NO_ROOM`]).
    pub(crate) fn room_mut(&mut self, index: u8) -> Option<&mut Room> {
        self.rooms.get_mut(usize::from(index))
    }

    /// The exit list of `room` (`dungeon+0xE5E4` counts, `+0xE624` lists, built by `0214D82C`):
    /// the room's junction tiles (terrain bit `0x8`) in column order, at most 0x20.
    // shortcut: the game fills the lists once at floor entry (and again from `021946FC`); this
    // scans the grid on each call, which gives the same list while the junction bits stay as
    // generation left them. Upgrade if a later step changes bit `0x8`.
    pub(crate) fn room_exits(&self, room: u8) -> Vec<(i16, i16)> {
        if room >= 0x20 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for x in 0..WIDTH {
            for y in 0..HEIGHT {
                let t = &self.tiles[y * WIDTH + x];
                if t.terrain & TERRAIN_JUNCTION != 0 && t.room == room && out.len() < 0x20 {
                    out.push((x as i16, y as i16));
                }
            }
        }
        out
    }

    pub(super) fn index(x: i32, y: i32) -> Option<usize> {
        let (x, y) = (usize::try_from(x).ok()?, usize::try_from(y).ok()?);
        (x < WIDTH && y < HEIGHT).then_some(y * WIDTH + x)
    }
}

/// Generation step 1 of a standard floor: the map split into `grid_x` by
/// `grid_y` cells. Returns the cell boundaries along each axis (`grid_x + 1`
/// and `grid_y + 1` values, starting at 0). Every cell spans `WIDTH / grid_x`
/// by `HEIGHT / grid_y` tiles, rounded down, so the last boundary can fall
/// short of the map edge. Uses no randomness.
///
/// # Panics
/// If `grid_x` or `grid_y` is zero.
#[must_use]
pub fn grid_bounds(grid_x: usize, grid_y: usize) -> (Vec<i32>, Vec<i32>) {
    let axis = |cells: usize, length: usize| -> Vec<i32> {
        let step = i32::try_from(length / cells).unwrap_or(i32::MAX);
        (0..=cells)
            .map(|i| i32::try_from(i).unwrap_or(i32::MAX) * step)
            .collect()
    };
    (axis(grid_x, WIDTH), axis(grid_y, HEIGHT))
}

/// Largest grid height the game's cell array holds (each grid column is 15
/// cells deep).
pub const MAX_GRID_Y: usize = 15;

/// Which grid cells a standard floor may use. Small and medium layouts run the
/// standard generator on a 4-wide grid and leave its right part unused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridMode {
    /// Every cell (large layout and the other generators).
    Full,
    /// Columns `x >= grid_x / 2` unused (small layout).
    LeftHalf,
    /// Columns `x >= grid_x * 3 / 4` unused (medium layout).
    LeftThreeQuarters,
}

/// One cell of the generation grid. Fields are added as the steps that use
/// them are reimplemented; the game's 30-byte record also holds flags that
/// step 2 clears and later steps set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GridCell {
    /// Room bounds, or the anchor tile `(start, start + 1)` for a cell without
    /// a room; set in step 4. Ends are exclusive.
    pub start_x: i16,
    pub start_y: i16,
    pub end_x: i16,
    pub end_y: i16,
    /// The cell is outside the area this floor uses.
    pub invalid: bool,
    /// The cell holds a room (otherwise a hallway anchor).
    pub has_room: bool,
    /// `+0x1C`: set in step 4 when floor-properties byte `+0x0D` has bit 2.
    /// Step 12 may cut the corners of the room; step 13 skips the cell.
    pub imperfect: bool,
    /// `+0x1D`: set in step 4 (80 % chance) when the floor-properties byte
    /// `+0x0C` is non-zero. Step 13 may build a secondary structure in the room.
    pub structure: bool,
    /// `+0x13`: the cell is linked to the cell north of it (`-y`). Step 5.
    pub north: bool,
    /// `+0x14`: linked to the cell south of it (`+y`). Step 5.
    pub south: bool,
    /// `+0x15`: linked to the cell west of it (`-x`). Step 5.
    pub west: bool,
    /// `+0x16`: linked to the cell east of it (`+x`). Step 5.
    pub east: bool,
    /// `+0x09`: flag not known yet; the extra-link pass of step 6 skips cells
    /// with it set. Nothing in steps 1 to 5 sets it.
    pub flag_09: bool,
    /// `+0x0F`: flag not known yet; step 7 only drops the room of an unlinked
    /// cell when it is clear. Nothing in steps 1 to 7 sets it.
    pub flag_0f: bool,
    /// `+0x0B`: set by step 6 when a hallway is dug to or from the cell.
    /// The extra-link pass needs it set on both cells.
    pub hallway_mark: bool,
    /// `+0x11`: set on the cell that the extra-link pass of step 6 links
    /// (the role of the flag is not known yet).
    pub extra_mark: bool,
    /// `+0x12`: set by the extra-link pass on both linked cells; the pass
    /// skips cells with it set.
    pub extra_linked: bool,
    /// `+0x0C`: the cell is the shop room (step 9).
    pub shop: bool,
    /// `+0x0E`: the cell is the monster house (step 10).
    pub monster_house: bool,
    /// `+0x10`: the cell is a maze room (step 8).
    pub maze: bool,
    /// `+0x17`: a hallway still to dig to the north. Copied from `north` at the
    /// start of step 6 and cleared when the hallway is dug.
    pub dig_north: bool,
    /// `+0x18`: a hallway still to dig to the south (copy of `south`).
    pub dig_south: bool,
    /// `+0x19`: a hallway still to dig to the west (copy of `west`).
    pub dig_west: bool,
    /// `+0x1A`: a hallway still to dig to the east (copy of `east`).
    pub dig_east: bool,
}

/// A side of a grid cell, numbered as `ov_0001::0214F224` numbers its walk
/// directions: 0 east, 1 north, 2 west, 3 south. Turning to the next
/// direction adds 1 (mod 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dir {
    East,
    North,
    West,
    South,
}

impl Dir {
    /// The direction with index `index` (taken mod 4).
    pub(super) const fn from_index(index: i32) -> Self {
        match index & 3 {
            0 => Self::East,
            1 => Self::North,
            2 => Self::West,
            _ => Self::South,
        }
    }

    pub(super) const fn next(self) -> Self {
        Self::from_index(self as i32 + 1)
    }

    pub(super) const fn opposite(self) -> Self {
        match self {
            Self::East => Self::West,
            Self::North => Self::South,
            Self::West => Self::East,
            Self::South => Self::North,
        }
    }
}

impl GridCell {
    pub(super) fn link(&self, dir: Dir) -> bool {
        match dir {
            Dir::East => self.east,
            Dir::North => self.north,
            Dir::West => self.west,
            Dir::South => self.south,
        }
    }

    pub(super) fn set_link(&mut self, dir: Dir) {
        match dir {
            Dir::East => self.east = true,
            Dir::North => self.north = true,
            Dir::West => self.west = true,
            Dir::South => self.south = true,
        }
    }

    /// How many of the four sides are linked.
    pub(super) fn link_count(&self) -> usize {
        [self.north, self.south, self.west, self.east]
            .into_iter()
            .filter(|&linked| linked)
            .count()
    }
}

/// The generation grid: `grid_x` by `grid_y` [`GridCell`]s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grid {
    pub(super) grid_x: usize,
    pub(super) grid_y: usize,
    pub(super) cells: Vec<GridCell>,
}

impl Grid {
    /// Generation step 2 of a standard floor (`ov_0001::0214FD7C`): every
    /// cell reset, marked as holding a room, and marked invalid when `mode`
    /// leaves its column unused. Uses no randomness.
    ///
    /// # Panics
    /// If `grid_y` is larger than [`MAX_GRID_Y`].
    #[must_use]
    pub fn new(grid_x: usize, grid_y: usize, mode: GridMode) -> Self {
        assert!(grid_y <= MAX_GRID_Y, "grid height {grid_y} > {MAX_GRID_Y}");
        let first_unused = match mode {
            GridMode::Full => usize::MAX,
            GridMode::LeftHalf => grid_x / 2,
            GridMode::LeftThreeQuarters => grid_x * 3 / 4,
        };
        let mut cells = Vec::with_capacity(grid_x * grid_y);
        for x in 0..grid_x {
            for _ in 0..grid_y {
                cells.push(GridCell {
                    invalid: x >= first_unused,
                    has_room: true,
                    ..GridCell::default()
                });
            }
        }
        Self {
            grid_x,
            grid_y,
            cells,
        }
    }

    #[must_use]
    pub const fn width(&self) -> usize {
        self.grid_x
    }

    #[must_use]
    pub const fn height(&self) -> usize {
        self.grid_y
    }

    /// The cell at column `x`, row `y`.
    ///
    /// # Panics
    /// If `(x, y)` is outside the grid.
    #[must_use]
    pub fn cell(&self, x: usize, y: usize) -> &GridCell {
        assert!(x < self.grid_x && y < self.grid_y);
        &self.cells[x * self.grid_y + y]
    }

    /// Mutable access to the cell at column `x`, row `y`.
    ///
    /// # Panics
    /// If `(x, y)` is outside the grid.
    pub fn cell_mut(&mut self, x: usize, y: usize) -> &mut GridCell {
        assert!(x < self.grid_x && y < self.grid_y);
        &mut self.cells[x * self.grid_y + y]
    }

    /// The cell next to `(x, y)` in `dir`, if it is inside the grid.
    pub(super) fn neighbour(&self, x: usize, y: usize, dir: Dir) -> Option<(usize, usize)> {
        match dir {
            Dir::East if x + 1 < self.grid_x => Some((x + 1, y)),
            Dir::North if y > 0 => Some((x, y - 1)),
            Dir::West if x > 0 => Some((x - 1, y)),
            Dir::South if y + 1 < self.grid_y => Some((x, y + 1)),
            _ => None,
        }
    }

    /// Links `(x, y)` and its neighbour in `dir` to each other.
    ///
    /// # Panics
    /// If the neighbour is outside the grid.
    pub(super) fn connect(&mut self, x: usize, y: usize, dir: Dir) {
        let (nx, ny) = self
            .neighbour(x, y, dir)
            .expect("connect: neighbour outside the grid");
        self.cell_mut(x, y).set_link(dir);
        self.cell_mut(nx, ny).set_link(dir.opposite());
    }

    /// Whether the cell east of `(x, y)` is marked invalid. The game reads
    /// this flag for every direction in the dead-end pass (see
    /// [`fill_dead_ends`]). Past the last column it reads the cleared cell
    /// that `ResetFloor` leaves there, so the answer is `false`.
    pub(super) fn east_neighbour_invalid(&self, x: usize, y: usize) -> bool {
        x + 1 < self.grid_x && self.cell(x + 1, y).invalid
    }
}


/// FNV-1a 64 over the spawn word (`u16`, little endian) of every tile, row by
/// row; `spawnFnv1a` of `floor_stages.py`.
#[must_use]
pub fn spawn_fnv1a(floor: &Floor) -> u64 {
    let mut hash = 0xCBF2_9CE4_8422_2325_u64;
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let tile = floor.tile(x as i32, y as i32).expect("in-map tile");
            for byte in tile.spawn_or_visibility.to_le_bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
    }
    hash
}

/// FNV-1a 64 over the terrain flags (`u16`, little endian) and the room of
/// every tile, row by row. `verification/v7-trace/floor_stages.py` computes the
/// same value from the retail ROM (`tilesFnv1a` at the entry of step 7).
#[must_use]
pub fn tiles_fnv1a(floor: &Floor) -> u64 {
    let mut hash = 0xCBF2_9CE4_8422_2325_u64;
    let mut feed = |byte: u8| {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    };
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let tile = floor.tile(x as i32, y as i32).expect("in-map tile");
            for byte in tile.terrain.to_le_bytes() {
                feed(byte);
            }
            feed(tile.room);
        }
    }
    hash
}

/// FNV-1a 64 over the game's tile record without its two entity pointers:
/// the first 12 of its 20 bytes (terrain, spawn word, graphics variant,
/// room, walkable neighbours, `unkE`, little endian), with the graphics
/// variant (`+0x04`, cosmetic, from the global RNG) fed as 0, row by row.
/// `layoutFnv1a` of `verification/v7-trace/floor_oracle.py`.
#[must_use]
pub fn layout_fnv1a(floor: &Floor) -> u64 {
    let mut hash = 0xCBF2_9CE4_8422_2325_u64;
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let tile = floor.tile(x as i32, y as i32).expect("in-map tile");
            let [t0, t1] = tile.terrain.to_le_bytes();
            let [s0, s1] = tile.spawn_or_visibility.to_le_bytes();
            let [w0, w1, w2, w3] = tile.walkable_neighbors;
            let [u0, u1] = tile.unk_e.to_le_bytes();
            for byte in [t0, t1, s0, s1, 0, tile.room, w0, w1, w2, w3, u0, u1] {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
    }
    hash
}

pub(super) fn set_bounds(cell: &mut GridCell, start_x: i32, start_y: i32, end_x: i32, end_y: i32) {
    // The game stores the bounds as 16-bit values.
    let short = |v: i32| i16::try_from(v).unwrap_or(i16::MAX);
    cell.start_x = short(start_x);
    cell.start_y = short(start_y);
    cell.end_x = short(end_x);
    cell.end_y = short(end_y);
}

/// Makes `(x, y)` open floor belonging to `room`. Out-of-map positions are
/// ignored; the grid bounds keep step 4 inside the map.
pub(super) fn open_tile(floor: &mut Floor, x: i32, y: i32, room: u8) {
    if let Some(tile) = floor.tile_mut(x, y) {
        tile.terrain = (tile.terrain & !TERRAIN_TYPE_MASK) | TERRAIN_FLOOR;
        tile.room = room;
    }
}


/// The room bound of a cell's start tile, read as the room that the extra
/// link paints over its rectangle.
pub(super) fn room_at_cell_start(floor: &Floor, cell: &GridCell) -> u8 {
    floor
        .tile(i32::from(cell.start_x), i32::from(cell.start_y))
        .map_or(NO_ROOM, |tile| tile.room)
}

/// Paints the tiles `[x0, x1) x [y0, y1)` as floor of `room`.
pub(super) fn paint_floor(floor: &mut Floor, (x0, x1): (i32, i32), (y0, y1): (i32, i32), room: u8) {
    for x in x0..x1 {
        for y in y0..y1 {
            if let Some(tile) = floor.tile_mut(x, y) {
                tile.terrain = (tile.terrain & !TERRAIN_TYPE_MASK) | TERRAIN_FLOOR;
                tile.room = room;
            }
        }
    }
}


/// Width and height of a cell's bounds.
pub(super) fn span(cell: &GridCell) -> (i32, i32) {
    (
        i32::from(cell.end_x) - i32::from(cell.start_x),
        i32::from(cell.end_y) - i32::from(cell.start_y),
    )
}

/// Terrain type at `(x, y)`; outside the map it reads as wall.
pub(super) fn terrain_type(floor: &Floor, x: i32, y: i32) -> u16 {
    floor
        .tile(x, y)
        .map_or(0, |t| t.terrain & TERRAIN_TYPE_MASK)
}

pub(super) fn make_wall(floor: &mut Floor, x: i32, y: i32) {
    if let Some(tile) = floor.tile_mut(x, y) {
        tile.terrain &= !TERRAIN_TYPE_MASK;
    }
}

/// Terrain type of the secondary terrain (water, lava or a chasm, by tileset).
pub(super) const TERRAIN_SECONDARY: u16 = 0x2;

/// Makes `(x, y)` the secondary terrain, with the extra terrain bits `extra`
/// (`ov_0001::0214CA90`).
pub(super) fn make_secondary(floor: &mut Floor, x: i32, y: i32, extra: u16) {
    if let Some(tile) = floor.tile_mut(x, y) {
        tile.terrain = (tile.terrain & !TERRAIN_TYPE_MASK) | TERRAIN_SECONDARY | extra;
    }
}


/// Room number at `(x, y)`; outside the map it reads as [`NO_ROOM`].
pub(super) fn room_at(floor: &Floor, x: i32, y: i32) -> u8 {
    floor.tile(x, y).map_or(NO_ROOM, |t| t.room)
}


/// The cell loop of layout cases 3 and 4, in row order. An invalid cell is
/// skipped. A cell without its room flag is an anchor: two draws (x, then y),
/// and its tile is open floor with room `0xFF`. A room makes four draws
/// (width, height, x, y) and takes the next room index from 0. `xb` and `yb`
/// are the cell boundaries.
pub(super) fn place_flagged_cells(
    floor: &mut Floor,
    grid: &mut Grid,
    xb: &[i32],
    yb: &[i32],
    rng: &mut DungeonRng,
) {
    let mut room_index: u8 = 0;
    for y in 0..grid.grid_y {
        for x in 0..grid.grid_x {
            let cell = *grid.cell(x, y);
            if cell.invalid {
                continue;
            }
            let (left, right) = (xb[x], xb[x + 1]);
            let (top, bottom) = (yb[y], yb[y + 1]);
            let (sx, sy) = (right - left, bottom - top);
            if !cell.has_room {
                let ax = rng.range(left + 1, left + 1 + sx - 3);
                let ay = rng.range(top + 1, top + 1 + sy - 3);
                set_bounds(grid.cell_mut(x, y), ax, ay, ax + 1, ay + 1);
                open_tile(floor, ax, ay, NO_ROOM);
                continue;
            }
            let w = rng.range(5, sx - 3);
            let h = rng.range(4, sy - 3);
            let rx = left + 2 + rng.int(sx - 3 - w);
            let ry = top + 2 + rng.int(sy - 3 - h);
            set_bounds(grid.cell_mut(x, y), rx, ry, rx + w, ry + h);
            for tx in rx..rx + w {
                for ty in ry..ry + h {
                    open_tile(floor, tx, ty, room_index);
                }
            }
            room_index = room_index.wrapping_add(1);
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use super::super::test_support::one_room_floor;

    #[test]
    fn reset_floor_has_a_wall_border() {
        let floor = Floor::new();
        for y in 0..HEIGHT as i32 {
            for x in 0..WIDTH as i32 {
                let t = floor.tile(x, y).unwrap();
                let border = x == 0 || y == 0 || x == WIDTH as i32 - 1 || y == HEIGHT as i32 - 1;
                assert_eq!(
                    t.terrain & TERRAIN_IMPASSABLE_WALL != 0,
                    border,
                    "({x}, {y})"
                );
                assert_eq!(t.room, NO_ROOM);
            }
        }
        assert!(floor.tile(-1, 0).is_none());
        assert!(floor.tile(WIDTH as i32, 0).is_none());
        assert!(floor.stairs.is_none());
    }

    #[test]
    fn grid_bounds_small_layout() {
        // The first floor of a new game uses a 4 x 2 grid (verification/v7-trace/floor_stages.py).
        let (xs, ys) = grid_bounds(4, 2);
        assert_eq!(xs, [0, 14, 28, 42, 56]);
        assert_eq!(ys, [0, 16, 32]);
    }


    #[test]
    fn init_grid_marks_unused_columns() {
        let small = Grid::new(4, 2, GridMode::LeftHalf);
        let medium = Grid::new(4, 3, GridMode::LeftThreeQuarters);
        let large = Grid::new(5, 4, GridMode::Full);
        for y in 0..2 {
            let used: Vec<bool> = (0..4).map(|x| !small.cell(x, y).invalid).collect();
            assert_eq!(used, [true, true, false, false]);
        }
        for y in 0..3 {
            let used: Vec<bool> = (0..4).map(|x| !medium.cell(x, y).invalid).collect();
            assert_eq!(used, [true, true, true, false]);
        }
        assert!(large.cells.iter().all(|c| !c.invalid && c.has_room));
    }


    #[test]
    fn grid_bounds_round_down() {
        let (xs, ys) = grid_bounds(5, 3);
        assert_eq!(xs, [0, 11, 22, 33, 44, 55]);
        assert_eq!(ys, [0, 10, 20, 30]);
    }


    #[test]
    fn room_exits_are_in_column_order_and_stop_at_0x20() {
        // (10, 15) comes before (12, 3): x is the outer loop, so row order would swap them.
        let mut floor = one_room_floor();
        for (x, y) in [(12, 3), (10, 15)] {
            open_tile(&mut floor, x, y, 3);
            floor.tile_mut(x, y).unwrap().terrain |= TERRAIN_JUNCTION;
        }
        assert_eq!(floor.room_exits(3), [(10, 15), (12, 3)]);

        // 40 junction tiles: the list keeps the first 0x20 in column order.
        let mut floor = Floor::new();
        for x in 0..5 {
            for y in 0..8 {
                open_tile(&mut floor, x, y, 0);
                floor.tile_mut(x, y).unwrap().terrain |= TERRAIN_JUNCTION;
            }
        }
        let first: Vec<(i16, i16)> = (0..4).flat_map(|x| (0..8).map(move |y| (x, y))).collect();
        assert_eq!(floor.room_exits(0), first);
    }

}
