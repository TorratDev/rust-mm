//! Dungeon floor map and the first steps of floor generation.
//!
//! The layout follows the game's (see `docs/re/structs.md`, "Tile", and
//! `docs/re/dungeon-generation.md`), but the types are our own: a floor is a
//! 56 x 32 grid of [`Tile`]s. Generation is being reimplemented step by step and
//! checked against `verification/v7-trace/floor_stages.py`, which records the
//! dungeon RNG state at every step of the game's generator.


mod beetle;
mod cleanup;
mod cross;
mod crossroads;
mod features;
mod fixed_room;
mod grid;
mod hallways;
mod layout;
mod line;
mod one_room_monster_house;
mod outer_ring;
mod outer_rooms;
mod secondary_terrain;
mod spawns;
mod standard;
mod structures;
mod two_rooms;

#[cfg(test)]
mod oracle_tests;
#[cfg(test)]
mod test_support;

pub use beetle::{BEETLE_XB, BEETLE_YB, link_beetle, merge_cells_down};
pub use cleanup::{
    TERRAIN_STAIRS, TERRAIN_UNREACHABLE, ensure_impassable_tiles_are_walls, finalize_junctions,
    finish_shop, floor_type, mark_hallway_junctions, reset_inner_boundary_tile_rows,
    resolve_invalid_spawns, secondary_to_terrain_3, stairs_always_reachable,
};
pub(crate) use cleanup::TERRAIN_JUNCTION;
pub use cross::{CROSS_XB, CROSS_YB, cross_grid, link_cross};
pub use crossroads::{CROSSROADS_XB, CROSSROADS_YB, place_crossroads_rooms};
pub use features::{
    RoomFeatures, TERRAIN_MONSTER_HOUSE, TERRAIN_SHOP, generate_maze_room,
    generate_monster_house, generate_shop,
};
pub use fixed_room::{
    FIXED_TILE_CODES, FIXED_TILE_ENTRY_SIZE, FixedRoomOut, FixedSpawn, StagedRoom,
    place_fixed_grid_rooms, place_fixed_room, set_fixed_tile, stamp_fixed_room,
};
pub use grid::{
    ANCHOR_ROOM, Floor, Grid, GridCell, GridMode, HEIGHT, MAX_GRID_Y, NO_ROOM, Room,
    TERRAIN_FLOOR, TERRAIN_IMPASSABLE_WALL, TERRAIN_TYPE_MASK, Tile, WIDTH, grid_bounds,
    layout_fnv1a, spawn_fnv1a, tiles_fnv1a,
};
pub use hallways::{create_hallways, ensure_connected_grid, generate_extra_hallways};
pub use layout::{
    Layout, LayoutPlan, MAX_LAYOUT_ATTEMPTS, MAX_STAIRS_ATTEMPTS, MIN_ROOM_TILES, MIN_ROOMS,
    attempt_has_rooms, plan_layout, stairs_check,
};
pub use line::{LINE_XB, LINE_YB};
pub use one_room_monster_house::generate_one_room_monster_house;
pub use outer_ring::{OUTER_RING_XB, OUTER_RING_YB, place_outer_ring_rooms};
pub use outer_rooms::{link_outer_rooms, outer_rooms_grid};
pub use secondary_terrain::generate_secondary_terrain;
pub use spawns::{
    EnemySpawn, SpawnCounts, SpawnState, enemy_spawn_spots, pick_spawn_tile, spawn_enemies,
    spawn_non_enemies,
};
pub(crate) use spawns::TERRAIN_NO_SPAWN;
pub use standard::{assign_connections, assign_rooms, connect_from, place_rooms};
pub use structures::{generate_room_imperfections, generate_secondary_structures};
pub use two_rooms::{TWO_ROOMS_HOUSE_CHANCE, TWO_ROOMS_XB, TWO_ROOMS_YB, place_two_rooms};
