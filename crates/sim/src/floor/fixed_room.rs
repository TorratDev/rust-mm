use super::*;
use crate::rng::DungeonRng;

use rescue_formats::fixedmap::{FixedMapEntry, TileStream};


use super::grid::{
    Floor, Grid, TERRAIN_TYPE_MASK,
    Tile, open_tile, set_bounds,
};


/// Size of one entry of the `0x10`-`0xDB` tile-code table (`021AC208`).
pub const FIXED_TILE_ENTRY_SIZE: usize = 16;
/// First and last tile code that goes through that table.
pub const FIXED_TILE_CODES: std::ops::RangeInclusive<u8> = 0x10..=0xDB;

/// A spawn the fixed-room tile setter (`02152B20`) asks for. The object system
/// is not ported, so they are only recorded, in setter order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixedSpawn {
    /// `02153190`: an item at `(x, y)`; `flags` is OR-ed into the item's byte 0.
    Item {
        id: u8,
        x: i16,
        y: i16,
        qty: i16,
        flags: u8,
    },
    /// `02152FAC`: a trap entity.
    Trap { id: u8, x: i16, y: i16, param: u8 },
    /// `02153018`: a monster (`id` `0x1A5` is the team-member marker, `tag` the slot).
    Monster {
        id: i16,
        x: i16,
        y: i16,
        tag: u8,
        code: u8,
    },
}

/// What the fixed-room tile setter writes besides tiles (dungeon fields and one
/// global of Blue). [blue-verified static: `docs/re/fixed-rooms.md`]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FixedRoomOut {
    /// Dungeon `+0xC0B8`: stairs position (code 4).
    pub stairs: Option<(i16, i16)>,
    /// Dungeon `+0xC0BC`: player spawn (codes 8 and `0x43`).
    pub player_spawn: Option<(i16, i16)>,
    /// Dungeon `+0x674`: position of code `0x45`.
    pub trap_pos: Option<(i16, i16)>,
    /// Dungeon `+0x67B`: item id a table entry left when `spawn_now` is false.
    pub item_67b: u8,
    /// Dungeon `+0xC0C0 + (slot - 1) * 4`: monster-slot positions.
    pub monster_slots: [Option<(i16, i16)>; 8],
    /// Global `021B45A8`: set by code 7 (the caller also passes it in).
    pub tileset_flag: bool,
    /// Item, trap and monster spawns requested; not run (object system). A
    /// spawn 0 call (see [`set_fixed_tile`]) records no item and no table trap,
    /// but still records a table monster and a code-`0x45` trap.
    pub spawns: Vec<FixedSpawn>,
    /// Set by a staged room (entry flags bit 0), read by the reveal
    /// `0215277C`, which is not ported.
    pub staged: Option<StagedRoom>,
}

/// What the stamp of a staged room (`02149E80`, entry flags bit 0) keeps for
/// the reveal. [blue-verified static: `docs/re/fixed-rooms.md`]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedRoom {
    /// Dungeon `+0xC0F0..=+0xC0FC`: the room rectangle `(x0, y0, x1, y1)`, ends exclusive.
    pub rect: [i32; 4],
    /// Dungeon `+0xC61C + dx * 8 + dy`: the tile code at offset `(dx, dy)` from
    /// `(x0, y0)`. Only the first 8 by 8 offsets are kept; the staged rooms
    /// are all at most 8 by 8 in the retail file.
    pub codes: [u8; 64],
}

fn set_type(tile: &mut Tile, kind: u16) {
    tile.terrain = (tile.terrain & !TERRAIN_TYPE_MASK) | kind;
}

/// The per-tile setter `02152B20` behind the wrapper `0214A318` (which sets
/// terrain bit `0x100` and room 0 first). `table` is the game's `0x10`-`0xDB`
/// table (220 entries of [`FIXED_TILE_ENTRY_SIZE`] bytes; game data, so the
/// caller supplies it). Terrain type numbers: 0 wall, 1 floor, 2 secondary, 3.
///
/// Not run: the spawns land in [`FixedRoomOut::spawns`]; code 7's call to
/// `0214961C` (the out-of-bounds tile global) is not modelled.
///
/// `spawn_now` is the setter's spawn argument. With `false`, an item is not
/// recorded (its id goes to [`FixedRoomOut::item_67b`]) and a table trap is not
/// recorded. A table monster and the code-`0x45` trap are recorded either way:
/// `02152B20` calls `02153018` and `02152FAC` for them outside the spawn test
/// [blue-verified static: `docs/re/fixed-rooms.md`].
///
/// # Panics
/// If a code in [`FIXED_TILE_CODES`] needs an entry that `table` lacks.
pub fn set_fixed_tile(
    tile: &mut Tile,
    code: u8,
    (x, y): (i16, i16),
    spawn_now: bool,
    table: &[u8],
    out: &mut FixedRoomOut,
) {
    tile.terrain |= 0x100;
    tile.room = 0;
    if code >= 0x10 {
        set_type(tile, 1);
    }
    let spawn_marker = |t: &mut Tile| t.spawn_or_visibility = (t.spawn_or_visibility | 1) & !2;
    match code {
        0 => set_type(tile, 1),
        1 => {
            set_type(tile, 0);
            tile.terrain &= !0x100;
            tile.room = NO_ROOM;
        }
        2 | 0x0D | 0x0E => {
            set_type(tile, 0);
            tile.terrain |= 0x10;
            tile.room = NO_ROOM;
        }
        4 => {
            set_type(tile, 1);
            out.stairs = Some((x, y));
        }
        5 => set_type(tile, 2),
        6 => {
            set_type(tile, 3);
            tile.room = NO_ROOM;
        }
        7 | 0x0A => {
            out.tileset_flag |= code == 7;
            set_type(tile, 3);
            tile.terrain |= 0x10;
            tile.room = NO_ROOM;
        }
        8 | 0x43 => {
            set_type(tile, 1);
            spawn_marker(tile);
            out.player_spawn = Some((x, y));
        }
        9 => {
            set_type(tile, 1);
            tile.room = NO_ROOM;
        }
        0x0B => {
            set_type(tile, 1);
            tile.terrain |= 0x800;
        }
        0x0C => {
            set_type(tile, 1);
            tile.terrain |= 0x1810;
        }
        0x44 => {
            // `02152B20` case 0x44 clears tile +2 bit 1 only: no spawn marker.
            tile.terrain |= 0x800;
            set_type(tile, 1);
            tile.spawn_or_visibility &= !2;
        }
        0x45 => {
            out.trap_pos = Some((x, y));
            out.spawns.push(FixedSpawn::Trap {
                id: 0xB,
                x,
                y,
                param: 0,
            });
            set_type(tile, 1);
        }
        c if FIXED_TILE_CODES.contains(&c) => {
            let at = usize::from(c - 0x10) * FIXED_TILE_ENTRY_SIZE;
            let e = table
                .get(at..at + FIXED_TILE_ENTRY_SIZE)
                .unwrap_or_else(|| panic!("fixed-room tile code {c:#x}: no entry in the table"));
            fixed_table_tile(tile, c, (x, y), spawn_now, e, out);
        }
        _ => {}
    }
}

/// Table path of the setter for entry `e` (16 bytes) of code `code`.
fn fixed_table_tile(
    tile: &mut Tile,
    code: u8,
    (x, y): (i16, i16),
    spawn_now: bool,
    e: &[u8],
    out: &mut FixedRoomOut,
) {
    let word = |at: usize| i16::from_le_bytes([e[at], e[at + 1]]);
    tile.room = e[0xC];
    let (item, slot) = (e[0], u32::from_le_bytes([e[4], e[5], e[6], e[7]]));
    if item == 0 {
        if slot != 0 {
            let at = usize::try_from(slot - 1).unwrap_or(usize::MAX);
            let cell = out
                .monster_slots
                .get_mut(at)
                .unwrap_or_else(|| panic!("fixed-room code {code:#x}: monster slot {slot}"));
            *cell = Some((x, y));
        }
    } else if spawn_now {
        let flags = e[4];
        out.spawns.push(FixedSpawn::Item {
            id: item,
            x,
            y,
            qty: word(2),
            flags,
        });
    } else {
        out.item_67b = item;
    }
    if word(8) != 0 {
        let (id, tag) = (word(8), e[0xA]);
        out.spawns.push(FixedSpawn::Monster {
            id,
            x,
            y,
            tag,
            code,
        });
    }
    if e[0xB] != 0x14 && spawn_now {
        let (id, param) = (e[0xB], e[0xD]);
        out.spawns.push(FixedSpawn::Trap { id, x, y, param });
    }
    if e[0xE] != 0 {
        set_type(tile, 2);
    }
}

/// `0214A0D4`: places fixed room `number` (below 50), a `w` by `h` block of
/// decoded tile codes with its top-left at `(5, 5)`, and makes every other tile
/// a wall (type 3 when [`FixedRoomOut::tileset_flag`] is set by then). `tileset`
/// is dungeon `+0x34AE`. No RNG. The caller then runs `FinalizeJunctions`.
///
/// For number 4 the rectangle x 2..=4, y 5..=16 gets terrain `0x10` and type 0
/// after the wall pass, whatever the tileset flag (`0214A0D4`, decompiled;
/// [blue-verified static]).
pub fn place_fixed_room(
    floor: &mut Floor,
    number: i16,
    entry: &FixedMapEntry<'_>,
    tileset: u8,
    table: &[u8],
    out: &mut FixedRoomOut,
) {
    let (w, h) = (i32::from(entry.width), i32::from(entry.height));
    let mut stream = TileStream::new(entry.stream);
    for y in 5..h + 5 {
        for x in 5..w + 5 {
            let code = stream.next_code();
            if let Some(t) = floor.tile_mut(x, y) {
                let pos = (i16::try_from(x).unwrap_or(0), i16::try_from(y).unwrap_or(0));
                set_fixed_tile(t, code, pos, true, table, out);
            }
        }
    }
    let outside = if out.tileset_flag { 3 } else { 0 };
    for y in 0..HEIGHT as i32 {
        for x in 0..WIDTH as i32 {
            let in_block = (5..w + 5).contains(&x) && (5..h + 5).contains(&y);
            if let Some(t) = floor.tile_mut(x, y) {
                if !in_block {
                    t.terrain |= 0x10;
                    set_type(t, outside);
                }
                // Number 4 only; after the wall pass, before the tileset pass.
                if number == 4 && (2..5).contains(&x) && (5..17).contains(&y) {
                    t.terrain |= 0x10;
                    set_type(t, 0);
                }
                if tileset > 0x3F && t.terrain & TERRAIN_TYPE_MASK == 0 {
                    t.terrain |= 0x10;
                }
            }
        }
    }
}

/// `0214A3D0` (a variant of step 4 for rooms from 50 on): cell `picked`
/// (`y * grid_x + x`) takes the fixed room's exact size `(fw, fh)` at its cell
/// offset without drawing; other room cells draw like step 4 with other
/// limits, and anchors are floor numbered [`NO_ROOM`]. Room bytes count the
/// room cells. [blue-verified static; not compared with [`place_rooms`]:
/// heights use `cell - 4` here and `cell - 3` there]
///
/// # Panics
/// If `xs` or `ys` is shorter than the grid needs.
pub fn place_fixed_grid_rooms(
    floor: &mut Floor,
    grid: &mut Grid,
    (xs, ys): (&[i32], &[i32]),
    picked: usize,
    (fw, fh): (u8, u8),
    rng: &mut DungeonRng,
) {
    let (gx, gy) = (grid.grid_x, grid.grid_y);
    let mut room_index: u8 = 0;
    for y in 0..gy {
        for x in 0..gx {
            let (x0, y0) = (xs[x] + 2, ys[y] + 2);
            let (cw, ch) = (xs[x + 1] - xs[x] - 4, ys[y + 1] - ys[y] - 4);
            if !grid.cell(x, y).has_room {
                let a = if x == 0 { 1 } else { 2 };
                let c = if y == 0 { 1 } else { 2 };
                let b = if x == gx - 1 { 2 } else { 4 };
                let d = if y == gy - 1 { 2 } else { 4 };
                let rx = rng.range(x0 + a, x0 + cw - b);
                let ry = rng.range(y0 + c, y0 + ch - d);
                set_bounds(grid.cell_mut(x, y), rx, ry, rx + 1, ry + 1);
                open_tile(floor, rx, ry, NO_ROOM);
                continue;
            }
            let (bounds, structure) = if y * gx + x == picked {
                ((x0, y0, x0 + i32::from(fw), y0 + i32::from(fh)), false)
            } else {
                let (min_w, max_w) = if gx < 3 { (10, 14) } else { (5, cw) };
                let (min_h, max_h) = if gy == 1 { (16, 24) } else { (5, ch) };
                let mut ww = rng.range(min_w, max_w);
                let mut hh = rng.range(min_h, max_h);
                if ww | 1 < max_w {
                    ww |= 1;
                }
                if hh | 1 < max_h {
                    hh |= 1;
                }
                ww = ww.min(hh * 3 / 2);
                hh = hh.min(ww * 3 / 2);
                let dx = rng.int(max_w - ww);
                let dy = rng.int(max_h - hh);
                ((x0 + dx, y0 + dy, x0 + dx + ww, y0 + dy + hh), true)
            };
            let (sx, sy, ex, ey) = bounds;
            set_bounds(grid.cell_mut(x, y), sx, sy, ex, ey);
            grid.cell_mut(x, y).structure |= structure;
            for ty in sy..ey {
                for tx in sx..ex {
                    open_tile(floor, tx, ty, room_index);
                }
            }
            room_index = room_index.wrapping_add(1);
        }
    }
}

/// `02149E80`: stamps the fixed room's tile stream into `cell`'s bounds, row by
/// row, keeping each tile's room byte. No RNG.
///
/// An entry with flags bit 0 set is a staged room: see [`stage_fixed_room`].
pub fn stamp_fixed_room(
    floor: &mut Floor,
    cell: &GridCell,
    entry: &FixedMapEntry<'_>,
    table: &[u8],
    out: &mut FixedRoomOut,
) {
    if entry.flags & 1 != 0 {
        stage_fixed_room(floor, cell, entry, table, out);
        return;
    }
    let mut stream = TileStream::new(entry.stream);
    for y in i32::from(cell.start_y)..i32::from(cell.end_y) {
        for x in i32::from(cell.start_x)..i32::from(cell.end_x) {
            let code = stream.next_code();
            if let Some(t) = floor.tile_mut(x, y) {
                let room = t.room;
                let pos = (i16::try_from(x).unwrap_or(0), i16::try_from(y).unwrap_or(0));
                set_fixed_tile(t, code, pos, true, table, out);
                t.room = room;
            }
        }
    }
}

/// The staged branch of `02149E80` (entry flags bit 0; the revealed rooms of
/// the retail file, entries 50-52, 54-60, 62, 63). Stores the room rectangle
/// and the 8 by 8 code buffer in `out.staged`. Each tile is set into a scratch
/// tile with spawn 0: its items and table traps are not recorded now (they
/// wait for the reveal), but its table monsters and code-`0x45` traps are
/// recorded at generation, as [`set_fixed_tile`] describes. The scratch tile is
/// copied into the map tile, keeping the map tile's room byte. Tiles at least
/// 2 inside the rectangle on every side then become a hidden placeholder:
/// terrain `0x0110` and the low byte of [`Tile::unk_e`] (tile `+0xA`) set to
/// `0xE`. The reveal `0215277C` is not ported. No RNG.
///
/// [blue-verified static, ROM data: `docs/re/fixed-rooms.md`]. The scratch
/// tile starts cleared: [hypothesis, the game's scratch contents before the
/// first tile are not run].
fn stage_fixed_room(
    floor: &mut Floor,
    cell: &GridCell,
    entry: &FixedMapEntry<'_>,
    table: &[u8],
    out: &mut FixedRoomOut,
) {
    let [x0, y0, x1, y1] = [cell.start_x, cell.start_y, cell.end_x, cell.end_y].map(i32::from);
    let mut staged = StagedRoom {
        rect: [x0, y0, x1, y1],
        codes: [0; 64],
    };
    let mut stream = TileStream::new(entry.stream);
    for y in y0..y1 {
        for x in x0..x1 {
            let code = stream.next_code();
            let (dx, dy) = (x - x0, y - y0);
            if (0..8).contains(&dx) && (0..8).contains(&dy) {
                // In range by the test above, so the index is below 64.
                staged.codes[usize::try_from(dx * 8 + dy).unwrap_or(0)] = code;
            }
            if let Some(t) = floor.tile_mut(x, y) {
                let room = t.room;
                let pos = (i16::try_from(x).unwrap_or(0), i16::try_from(y).unwrap_or(0));
                let mut scratch = Tile::EMPTY;
                set_fixed_tile(&mut scratch, code, pos, false, table, out);
                *t = scratch;
                t.room = room;
            }
        }
    }
    for y in (y0 + 2)..(y1 - 2) {
        for x in (x0 + 2)..(x1 - 2) {
            if let Some(t) = floor.tile_mut(x, y) {
                t.terrain = 0x0110;
                t.unk_e = (t.unk_e & 0xFF00) | 0x0E;
            }
        }
    }
    out.staged = Some(staged);
}


#[cfg(test)]
mod tests {
    use super::*;
    use super::super::grid::NO_ROOM;
    use super::super::test_support::steps_from;

    fn setter(code: u8, table: &[u8], spawn_now: bool) -> (Tile, FixedRoomOut) {
        let mut t = Tile::EMPTY;
        let mut out = FixedRoomOut::default();
        set_fixed_tile(&mut t, code, (3, 4), spawn_now, table, &mut out);
        (t, out)
    }

    #[test]
    fn fixed_tile_setter_code_44_clears_bit_1_only() {
        // `02152B20` case 0x44: `p[1] &= 0xfffd`, no spawn marker (bit 0 kept).
        for (before, after) in [(0x0, 0x0), (0x2, 0x0), (0x1, 0x1), (0x3, 0x1)] {
            let mut t = Tile::EMPTY;
            t.spawn_or_visibility = before;
            let mut out = FixedRoomOut::default();
            set_fixed_tile(&mut t, 0x44, (3, 4), true, &[], &mut out);
            assert_eq!(t.spawn_or_visibility, after, "before {before:#x}");
            assert_eq!(t.terrain & 0x800, 0x800);
            assert!(out.spawns.is_empty() && out.player_spawn.is_none());
        }
    }

    #[test]
    fn fixed_tile_setter_codes() {
        // (code, terrain, room, spawn word) after the wrapper's 0x100 and room 0.
        let rows = [
            (0, 0x101, 0, 0),
            (1, 0x000, NO_ROOM, 0),
            (2, 0x010 | 0x100, NO_ROOM, 0),
            (3, 0x100, 0, 0),
            (4, 0x101, 0, 0),
            (5, 0x102, 0, 0),
            (6, 0x103, NO_ROOM, 0),
            (0x0A, 0x113, NO_ROOM, 0),
            (8, 0x101, 0, 1),
            (9, 0x101, NO_ROOM, 0),
            (0x0B, 0x901, 0, 0),
            (0x0C, 0x1911, 0, 0),
            (0x0D, 0x110, NO_ROOM, 0),
            (0x44, 0x901, 0, 0),
            (0x0F, 0x100, 0, 0),
            (0xDC, 0x101, 0, 0),
        ];
        for (code, terrain, room, spawn) in rows {
            let (t, _) = setter(code, &[], true);
            assert_eq!(
                (t.terrain, t.room, t.spawn_or_visibility),
                (terrain, room, spawn),
                "{code:#x}"
            );
        }
        assert_eq!(setter(4, &[], true).1.stairs, Some((3, 4)));
        assert_eq!(setter(0x43, &[], true).1.player_spawn, Some((3, 4)));
        let (t, out) = setter(7, &[], true);
        assert!(out.tileset_flag && t.terrain == 0x113);
        // The code-0x45 trap is recorded whatever the spawn argument is.
        for spawn_now in [false, true] {
            let (_, out) = setter(0x45, &[], spawn_now);
            assert_eq!(out.trap_pos, Some((3, 4)));
            assert_eq!(
                out.spawns,
                [FixedSpawn::Trap {
                    id: 0xB,
                    x: 3,
                    y: 4,
                    param: 0
                }]
            );
        }
    }

    #[test]
    fn fixed_tile_table_path() {
        // Entry for code 0x11: item 5 qty 2 flags 3, monster 0x1A5 tag 0x21, no trap, room 7.
        let mut table = vec![0u8; 2 * FIXED_TILE_ENTRY_SIZE];
        for e in table.chunks_mut(FIXED_TILE_ENTRY_SIZE) {
            e[0xB] = 0x14;
        }
        let e = &mut table[FIXED_TILE_ENTRY_SIZE..];
        e[0] = 5;
        e[2] = 2;
        e[4] = 3;
        e[8..10].copy_from_slice(&0x1A5i16.to_le_bytes());
        e[0xA] = 0x21;
        e[0xC] = 7;
        let (t, out) = setter(0x11, &table, true);
        assert_eq!((t.terrain & 3, t.room), (1, 7));
        assert_eq!(
            out.spawns,
            [
                FixedSpawn::Item {
                    id: 5,
                    x: 3,
                    y: 4,
                    qty: 2,
                    flags: 3
                },
                FixedSpawn::Monster {
                    id: 0x1A5,
                    x: 3,
                    y: 4,
                    tag: 0x21,
                    code: 0x11
                },
            ]
        );
        // Not spawning now: the item id is only kept in +0x67B, but the monster is still spawned.
        let out = setter(0x11, &table, false).1;
        assert_eq!(out.item_67b, 5);
        assert_eq!(
            out.spawns,
            [FixedSpawn::Monster {
                id: 0x1A5,
                x: 3,
                y: 4,
                tag: 0x21,
                code: 0x11
            }]
        );
        // Item 0 with slot 2 records a position; a type-2 flag overrides floor; a trap fires.
        let e = &mut table[..FIXED_TILE_ENTRY_SIZE];
        (e[4], e[0xB], e[0xD], e[0xE]) = (2, 9, 6, 1);
        let (t, out) = setter(0x10, &table, true);
        assert_eq!(t.terrain & 3, 2);
        assert_eq!(out.monster_slots[1], Some((3, 4)));
        assert_eq!(
            out.spawns,
            [FixedSpawn::Trap {
                id: 9,
                x: 3,
                y: 4,
                param: 6
            }]
        );
    }

    #[test]
    fn small_fixed_room_is_a_block_at_5_5_in_a_wall() {
        // 2 x 2 block: codes 0, 0, then 4 (stairs), 8 (player).
        let stream = [0x01, 0x40, 0x80];
        let entry = FixedMapEntry {
            width: 2,
            height: 2,
            flags: 0,
            stream: &stream,
        };
        let mut floor = Floor::new();
        let mut out = FixedRoomOut::default();
        place_fixed_room(&mut floor, 1, &entry, 0, &[], &mut out);
        assert_eq!(out.stairs, Some((5, 6)));
        assert_eq!(out.player_spawn, Some((6, 6)));
        for (x, y) in [(5, 5), (6, 5), (5, 6), (6, 6)] {
            assert_eq!(floor.tile(x, y).unwrap().terrain & 3, 1, "({x}, {y})");
        }
        let outside = floor.tile(7, 5).unwrap();
        assert_eq!(outside.terrain & 0x13, 0x10);
        // A tileset above 0x3F walls every type-0 tile, and the code-7 flag makes type 3 outside.
        let mut out = FixedRoomOut {
            tileset_flag: true,
            ..Default::default()
        };
        place_fixed_room(&mut floor, 1, &entry, 0x40, &[], &mut out);
        assert_eq!(floor.tile(7, 5).unwrap().terrain & 0x13, 0x13);
        // Tileset 0x40 walls a type-0 tile; 0x3F leaves it. The block holds a wall code (1).
        let walled = |tileset| {
            let stream = [0x10];
            let one = FixedMapEntry {
                width: 1,
                height: 1,
                flags: 0,
                stream: &stream,
            };
            let mut f = Floor::new();
            let mut o = FixedRoomOut::default();
            place_fixed_room(&mut f, 1, &one, tileset, &[], &mut o);
            f.tile(5, 5).unwrap().terrain & 0x10 != 0
        };
        assert!(walled(0x40) && !walled(0x3F));
    }

    #[test]
    fn fixed_grid_rooms_give_the_picked_cell_the_exact_size_without_draws() {
        // 1 x 1 grid: only the picked cell, so no RNG at all.
        let (xs, ys) = grid_bounds(1, 1);
        let mut grid = Grid::new(1, 1, GridMode::Full);
        let mut floor = Floor::new();
        let mut rng = DungeonRng::new(7);
        place_fixed_grid_rooms(&mut floor, &mut grid, (&xs, &ys), 0, (9, 7), &mut rng);
        assert_eq!(rng, DungeonRng::new(7));
        let c = grid.cell(0, 0);
        assert_eq!((c.start_x, c.start_y, c.end_x, c.end_y), (2, 2, 11, 9));
        assert!(!c.structure);
        assert_eq!(
            (
                floor.tile(10, 8).unwrap().room,
                floor.tile(11, 8).unwrap().room
            ),
            (0, NO_ROOM)
        );
        // A 3 x 1 grid (width 18 cells): the other room cells draw and set the +0x1D flag;
        // an anchor cell takes two draws and a 0xFF floor tile.
        let (xs, ys) = grid_bounds(3, 1);
        let mut grid = Grid::new(3, 1, GridMode::Full);
        grid.cell_mut(2, 0).has_room = false;
        let mut rng = DungeonRng::new(7);
        place_fixed_grid_rooms(&mut floor, &mut grid, (&xs, &ys), 0, (9, 7), &mut rng);
        assert!(!grid.cell(0, 0).structure && grid.cell(1, 0).structure);
        // Picked cell: none. Room cell 1: width, height, dx, dy. Anchor: x, y. Six in all.
        assert_eq!(rng, steps_from(7, 6));
        let a = grid.cell(2, 0);
        assert_eq!(
            floor
                .tile(i32::from(a.start_x), i32::from(a.start_y))
                .unwrap()
                .room,
            NO_ROOM
        );
        assert_eq!(grid.cell(0, 0).end_x - grid.cell(0, 0).start_x, 9);
    }

    #[test]
    fn stamp_keeps_the_room_byte() {
        let mut floor = Floor::new();
        let cell = GridCell {
            start_x: 4,
            start_y: 4,
            end_x: 6,
            end_y: 5,
            has_room: true,
            ..GridCell::default()
        };
        floor.tile_mut(4, 4).unwrap().room = 3;
        let stream = [0x00, 0x40];
        let entry = FixedMapEntry {
            width: 2,
            height: 1,
            flags: 0,
            stream: &stream,
        };
        let mut out = FixedRoomOut::default();
        stamp_fixed_room(&mut floor, &cell, &entry, &[], &mut out);
        assert_eq!(
            (
                floor.tile(4, 4).unwrap().room,
                floor.tile(4, 4).unwrap().terrain & 3
            ),
            (3, 1)
        );
        assert_eq!(out.stairs, Some((5, 4)));
        assert!(out.staged.is_none());
    }

    #[test]
    fn staged_room_is_a_placeholder() {
        // Cell 7 x 6 at (3, 3). Code 0x11 (table entry 1: monster 0x1A5, no trap) at
        // the first tile, stairs (code 4) at offset (2, 1). Everything else is code 0.
        let mut stream = vec![0x0E, 0x11];
        stream.resize(2 + 41, 0x00);
        stream[2 + 8] = 0x40;
        let entry = FixedMapEntry {
            width: 7,
            height: 6,
            flags: 1,
            stream: &stream,
        };
        let mut table = vec![0u8; 2 * FIXED_TILE_ENTRY_SIZE];
        for e in table.chunks_mut(FIXED_TILE_ENTRY_SIZE) {
            e[0xB] = 0x14;
        }
        table[FIXED_TILE_ENTRY_SIZE + 8..FIXED_TILE_ENTRY_SIZE + 10]
            .copy_from_slice(&0x1A5i16.to_le_bytes());
        let cell = GridCell {
            start_x: 3,
            start_y: 3,
            end_x: 10,
            end_y: 9,
            has_room: true,
            ..GridCell::default()
        };
        let mut floor = Floor::new();
        for y in 3..9 {
            for x in 3..10 {
                floor.tile_mut(x, y).unwrap().room = 7;
            }
        }
        let mut out = FixedRoomOut::default();
        stamp_fixed_room(&mut floor, &cell, &entry, &table, &mut out);

        // The rectangle and the 8 by 8 buffer (offset (dx, dy) at dx * 8 + dy).
        let staged = out.staged.as_ref().expect("staged room recorded");
        assert_eq!(staged.rect, [3, 3, 10, 9]);
        assert_eq!((staged.codes[0], staged.codes[2 * 8 + 1]), (0x11, 4));
        assert_eq!(staged.codes.iter().filter(|&&c| c != 0).count(), 2);
        // Spawn 0 still records the table monster at generation; the stairs are written.
        assert_eq!(
            out.spawns,
            [FixedSpawn::Monster {
                id: 0x1A5,
                x: 3,
                y: 3,
                tag: 0,
                code: 0x11
            }]
        );
        assert_eq!(out.stairs, Some((5, 4)));
        // Every tile keeps its room byte.
        for y in 3..9 {
            for x in 3..10 {
                assert_eq!(floor.tile(x, y).unwrap().room, 7, "({x}, {y})");
            }
        }
        // The copied scratch tile is the setter's result: the table path's type 1 at (3, 3).
        assert_eq!(floor.tile(3, 3).unwrap().terrain & 3, 1);
        // Tiles at least 2 inside on every side: x in 5..8, y in 5..7 (exclusive ends).
        for y in 3..9 {
            for x in 3..10 {
                let t = floor.tile(x, y).unwrap();
                let inside = (5..8).contains(&x) && (5..7).contains(&y);
                if inside {
                    assert_eq!((t.terrain, t.unk_e), (0x0110, 0xE), "({x}, {y})");
                } else {
                    assert_ne!(t.terrain, 0x0110, "({x}, {y})");
                    assert_eq!(t.unk_e, 0, "({x}, {y})");
                }
            }
        }
    }

    #[test]
    fn number_4_rectangle_is_applied_with_or_without_the_tileset_flag() {
        // One tile of code 7 at (5, 5) sets the tileset flag, so the walls are type 3.
        let stream = [0x70];
        let one = FixedMapEntry {
            width: 1,
            height: 1,
            flags: 0,
            stream: &stream,
        };
        let mut floor = Floor::new();
        let mut out = FixedRoomOut::default();
        place_fixed_room(&mut floor, 4, &one, 0, &[], &mut out);
        assert!(out.tileset_flag);
        // The rectangle x 2..=4, y 5..=16: impassable, type 0.
        for y in 5..=16 {
            for x in 2..=4 {
                let t = floor.tile(x, y).unwrap();
                assert_eq!(t.terrain & 0x13, 0x10, "({x}, {y})");
            }
        }
        // Just outside the rectangle, the wall type of the flag stays (3).
        for (x, y) in [(1, 10), (2, 4), (2, 17), (5, 16), (4, 17), (5, 17)] {
            assert_eq!(floor.tile(x, y).unwrap().terrain & 3, 3, "({x}, {y})");
        }
        // The tileset pass after the rectangle: a tileset above 0x3F gives the same tiles.
        let mut walled = Floor::new();
        place_fixed_room(
            &mut walled,
            4,
            &one,
            0x40,
            &[],
            &mut FixedRoomOut::default(),
        );
        assert_eq!(walled.tile(4, 16).unwrap().terrain & 0x13, 0x10);
        // Without the flag, number 4 still runs (its rectangle is type 0 either way).
        let floor_stream = [0x00];
        let plain = FixedMapEntry {
            stream: &floor_stream,
            ..one
        };
        let mut plain_floor = Floor::new();
        place_fixed_room(
            &mut plain_floor,
            4,
            &plain,
            0,
            &[],
            &mut FixedRoomOut::default(),
        );
        assert_eq!(plain_floor.tile(2, 5).unwrap().terrain & 0x13, 0x10);
        // Number 3 with the same flag gets no rectangle: (2, 5) stays a wall of type 3.
        let mut other = Floor::new();
        place_fixed_room(&mut other, 3, &one, 0, &[], &mut FixedRoomOut::default());
        assert_eq!(other.tile(2, 5).unwrap().terrain & 3, 3);
    }

}
