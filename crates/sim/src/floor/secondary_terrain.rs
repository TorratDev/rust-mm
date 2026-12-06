use super::*;
use crate::rng::DungeonRng;

use super::grid::{
    Floor, HEIGHT, TERRAIN_IMPASSABLE_WALL, TERRAIN_SECONDARY, TERRAIN_TYPE_MASK, WIDTH,
    terrain_type,
};

/// `ov_0001::0214B2F8`: a wall tile that is not an impassable wall becomes the
/// secondary terrain. Outside the map nothing happens.
fn wall_to_secondary(floor: &mut Floor, x: i32, y: i32) {
    if let Some(tile) = floor.tile_mut(x, y)
        && tile.terrain & (TERRAIN_TYPE_MASK | TERRAIN_IMPASSABLE_WALL) == 0
    {
        tile.terrain |= TERRAIN_SECONDARY;
    }
}

/// How many of the eight tiles around `(x, y)` are the secondary terrain.
fn secondary_neighbours(floor: &Floor, x: i32, y: i32) -> usize {
    (-1..=1)
        .flat_map(|dx| (-1..=1).map(move |dy| (dx, dy)))
        .filter(|&(dx, dy)| (dx, dy) != (0, 0))
        .filter(|&(dx, dy)| terrain_type(floor, x + dx, y + dy) == TERRAIN_SECONDARY)
        .count()
}

/// One winding stripe of the secondary terrain: it starts at a random column on
/// the top or bottom row and runs vertically for 2 to 7 tiles, then sideways
/// for 2 to 7 tiles, and so on, until it leaves the map at the top or bottom.
/// Stepping onto the secondary terrain (its own earlier path, or a stripe from
/// before) ends it. Once it has covered a random 10 to 59 tiles it grows a
/// lumpy edge: 64 random points within 3 tiles of the head that touch the
/// terrain are filled, then every tile within 3 tiles with 4 or more neighbours
/// of it is.
fn secondary_stripe(floor: &mut Floor, rng: &mut DungeonRng) {
    let from_bottom = rng.int(100) < 50;
    let mut y = if from_bottom { HEIGHT as i32 - 1 } else { 0 };
    let mut dy = if from_bottom { -1 } else { 1 };
    let mut dx = 0;
    let mut until_lumps = rng.int(50) + 10;
    let mut x = rng.range(2, 54);
    let mut steps = rng.int(6) + 2;
    loop {
        while steps != 0 {
            if (0..WIDTH as i32).contains(&x) {
                if terrain_type(floor, x, y) == TERRAIN_SECONDARY {
                    return;
                }
                wall_to_secondary(floor, x, y);
            }
            steps -= 1;
            x += dx;
            y += dy;
            if !(0..HEIGHT as i32).contains(&y) {
                break;
            }
            until_lumps -= 1;
            if until_lumps == 0 {
                for _ in 0..64 {
                    let px = x + rng.int(7) - 3;
                    let py = y + rng.int(7) - 3;
                    if (2..WIDTH as i32 - 2).contains(&px)
                        && (2..HEIGHT as i32 - 2).contains(&py)
                        && secondary_neighbours(floor, px, py) > 0
                    {
                        wall_to_secondary(floor, px, py);
                    }
                }
                for px in x - 3..=x + 3 {
                    for py in y - 3..=y + 3 {
                        if (2..WIDTH as i32 - 2).contains(&px)
                            && (2..HEIGHT as i32 - 2).contains(&py)
                            && secondary_neighbours(floor, px, py) >= 4
                        {
                            wall_to_secondary(floor, px, py);
                        }
                    }
                }
            }
        }
        // Turn: a vertical run is followed by a sideways one (left or right
        // by a draw), a sideways run by the original vertical direction.
        if dx == 0 {
            dy = 0;
            dx = if rng.int(100) < 50 { -1 } else { 1 };
        } else {
            dx = 0;
            dy = if from_bottom { -1 } else { 1 };
        }
        if !(0..HEIGHT as i32).contains(&y) {
            return;
        }
        steps = rng.int(6) + 2;
    }
}

/// One pond of the secondary terrain: a random point at least 1 tile from the
/// map edge (up to 200 tries, then none), and a 10 x 10 block around it whose
/// border is marked and whose inside is filled by 80 random marks that touch a
/// marked tile (4 neighbours). Every tile of the block left unmarked becomes
/// the secondary terrain, so the pond is the hole the marks leave.
fn secondary_pond(floor: &mut Floor, rng: &mut DungeonRng) {
    let Some((px, py)) = (0..200)
        .map(|_| (rng.range(0, WIDTH as i32), rng.range(0, HEIGHT as i32)))
        .find(|&(x, y)| (1..WIDTH as i32 - 1).contains(&x) && (1..HEIGHT as i32 - 1).contains(&y))
    else {
        return;
    };
    let mut marked = [[false; 10]; 10];
    for (a, row) in marked.iter_mut().enumerate() {
        for (b, cell) in row.iter_mut().enumerate() {
            *cell = a == 0 || a == 9 || b == 0 || b == 9;
        }
    }
    for _ in 0..80 {
        let a = usize::try_from(rng.int(8) + 1).unwrap_or(1);
        let b = usize::try_from(rng.int(8) + 1).unwrap_or(1);
        if marked[a - 1][b] || marked[a + 1][b] || marked[a][b - 1] || marked[a][b + 1] {
            marked[a][b] = true;
        }
    }
    for (a, row) in marked.iter().enumerate() {
        for (b, &cell) in row.iter().enumerate() {
            if !cell {
                wall_to_secondary(floor, px + a as i32 - 5, py + b as i32 - 5);
            }
        }
    }
}

/// `ov_0001::0214AAF8` (`GenerateSecondaryTerrainFormations(1, props)` in
/// `pmd-red`; a `[red-hypothesis]` name): water, lava or a chasm, by tileset, as
/// the terrain type 2. Runs only when bit 0 of floor-properties byte `+0x0D` is
/// set (not the case on the first floor, so it draws nothing there). It draws
/// the number of stripes (1, 1, 1, 2, 2, 2, 3 or 3, by `DungeonRandInt(8)`),
/// builds each with [`secondary_stripe`], then `ponds` ponds (floor-properties
/// byte `+0x15`) with [`secondary_pond`]. A last pass over the map keeps the
/// terrain only where it is at least 2 tiles from the edge and not a shop,
/// monster house or flagged tile (`0x160` in the terrain word, or bit 0 of the
/// second word); the flagged tiles become floor, the others wall.
pub fn generate_secondary_terrain(floor: &mut Floor, byte_0d: u8, ponds: u8, rng: &mut DungeonRng) {
    if byte_0d & 1 == 0 {
        return;
    }
    let stripes = [1, 1, 1, 2, 2, 2, 3, 3][usize::try_from(rng.int(8)).unwrap_or(0)];
    for _ in 0..stripes {
        secondary_stripe(floor, rng);
    }
    for _ in 0..ponds {
        secondary_pond(floor, rng);
    }
    for x in 0..WIDTH as i32 {
        for y in 0..HEIGHT as i32 {
            let Some(tile) = floor.tile_mut(x, y) else {
                continue;
            };
            if tile.terrain & TERRAIN_TYPE_MASK != TERRAIN_SECONDARY {
                continue;
            }
            if tile.terrain & 0x160 != 0 || tile.spawn_or_visibility & 1 != 0 {
                tile.terrain = (tile.terrain & !TERRAIN_TYPE_MASK) | TERRAIN_FLOOR;
            } else if !((2..WIDTH as i32 - 1).contains(&x) && (2..HEIGHT as i32 - 1).contains(&y)) {
                tile.terrain &= !TERRAIN_TYPE_MASK;
            }
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use super::super::cleanup::{
        ensure_impassable_tiles_are_walls, finalize_junctions, reset_inner_boundary_tile_rows,
    };
    
    use super::super::grid::tiles_fnv1a;
    use super::super::hallways::generate_extra_hallways;
    
    use super::super::test_support::floor_before_features;

    /// `GenerateSecondaryTerrainFormations` on the retail ROM, from
    /// `floor_stages.py --force-secondary PONDS` (the first floor turns it
    /// off): the grid height and the RNG states at the entries of steps 3 and
    /// 5, the number of ponds (`None`: not forced, so the step does nothing),
    /// then the RNG state and `tilesFnv1a` at the step's entry and at the entry
    /// of `SpawnNonEnemies`. The natural seed and the three forced seeds come
    /// first, then more forced seeds; the last RNG state includes the draw for
    /// the itemless house that comes between the two checkpoints.
    type SecondaryRow = (usize, u32, u32, Option<u8>, (u32, u64), (u32, u64));

    const SECONDARY_ROWS: &[SecondaryRow] = &[
        (
            2,
            1410305108,
            2134860938,
            None,
            (984344710, 0xbcf5b4263ff9d1e9),
            (421756639, 0xbcf5b4263ff9d1e9),
        ),
        (
            2,
            1410305108,
            2134860938,
            Some(3),
            (984344710, 0xbcf5b4263ff9d1e9),
            (810328609, 0x316b9e3419347ae9),
        ),
        (
            2,
            985678915,
            3860814012,
            None,
            (1462097070, 0x94d7066093b792c3),
            (1043817127, 0x94d7066093b792c3),
        ),
        (
            2,
            985678915,
            3860814012,
            Some(3),
            (1462097070, 0x94d7066093b792c3),
            (3452531741, 0x6d4964d2d16dad15),
        ),
        (
            2,
            1477956308,
            3196431495,
            None,
            (764592701, 0x520e24f7aa329aef),
            (2555756818, 0x520e24f7aa329aef),
        ),
        (
            2,
            1477956308,
            3196431495,
            Some(3),
            (764592701, 0x520e24f7aa329aef),
            (1244542666, 0xe091d9cf4c81bac3),
        ),
        (
            3,
            3889763896,
            2379107274,
            None,
            (1671193971, 0x4ef1904d755692ba),
            (3729880928, 0x4ef1904d755692ba),
        ),
        (
            3,
            3889763896,
            2379107274,
            Some(3),
            (1671193971, 0x4ef1904d755692ba),
            (3817175678, 0x8f4ceed0ecf63d06),
        ),
        (
            2,
            1031762507,
            704037417,
            Some(4),
            (3175693038, 0x3b95714954898ed5),
            (4225868913, 0x109549ddb52685d9),
        ),
        (
            3,
            4109621265,
            3458849308,
            Some(4),
            (670001766, 0x0e65868c85d25864),
            (3688638145, 0x4f3b47db1a438616),
        ),
        (
            2,
            1068349216,
            2834300022,
            Some(4),
            (3554079142, 0x0be7d7bb5cd325ea),
            (2558603250, 0xeac95c5c4155e18c),
        ),
        (
            2,
            2052513785,
            4193080618,
            Some(4),
            (2125820566, 0xd9e68b9f4f728716),
            (3121261179, 0x8abcb2c66ea9c98c),
        ),
        (
            2,
            752411725,
            2077545230,
            Some(4),
            (4103512569, 0x1740147978621222),
            (375417557, 0x480c8734d8daae6a),
        ),
        (
            2,
            1586214204,
            3871952690,
            Some(4),
            (2362988417, 0x44f5e3cf944e74f5),
            (3814387899, 0xb15dcdb61c6565b9),
        ),
        (
            3,
            2185703870,
            11885440,
            Some(4),
            (4063945599, 0x6b530485acda3696),
            (2916533633, 0x184b74d150a62c20),
        ),
        (
            3,
            3943766742,
            517664088,
            Some(0),
            (4055765272, 0x4d6f601f13eb38b3),
            (53342706, 0xb7752ceb966e5a9d),
        ),
        (
            3,
            3943766742,
            517664088,
            Some(12),
            (4055765272, 0x4d6f601f13eb38b3),
            (3522039756, 0x3caf02365cfbcf67),
        ),
        (
            3,
            3943766742,
            517664088,
            Some(4),
            (4055765272, 0x4d6f601f13eb38b3),
            (45155174, 0x1cd167097d6e538f),
        ),
        (
            2,
            1799538090,
            1915798426,
            Some(0),
            (3355430540, 0x6f921a898a7e8287),
            (3717959798, 0x4437c24d9b691abd),
        ),
        (
            2,
            1799538090,
            1915798426,
            Some(12),
            (3355430540, 0x6f921a898a7e8287),
            (219245982, 0x51de4670199e6123),
        ),
        (
            2,
            1799538090,
            1915798426,
            Some(4),
            (3355430540, 0x6f921a898a7e8287),
            (542402862, 0x5bc02da901302427),
        ),
        (
            2,
            582192186,
            4158871296,
            Some(4),
            (3268438712, 0xef0b583623b52e62),
            (1977936500, 0x513e3cc411cc3704),
        ),
        (
            3,
            3322329749,
            1905100559,
            Some(4),
            (1973797867, 0x931b6949a85d125f),
            (3173951125, 0xaf0251c36b69b6df),
        ),
        (
            2,
            184663476,
            79693546,
            Some(4),
            (1932714545, 0x238a1d0b045578de),
            (824320746, 0x75222e19bc15b526),
        ),
        (
            2,
            2094663780,
            149633562,
            Some(4),
            (1742621029, 0xf1ed5442ac1ecd37),
            (2900350877, 0x0da1da2193ff823b),
        ),
        (
            3,
            2715685190,
            2303111271,
            Some(4),
            (4262172640, 0x211efacf96ef864f),
            (1258307009, 0xed6fa9232e18ebfb),
        ),
        (
            2,
            702125919,
            2280820214,
            Some(4),
            (2282005893, 0x8fd674f108ae0142),
            (3119072417, 0x59e22f9b970e0bc8),
        ),
        (
            2,
            248168963,
            1668987260,
            Some(4),
            (1531826, 0x9059d0c1d932d48d),
            (2852704713, 0xc376f0c4e7c242ab),
        ),
    ];

    #[test]
    fn secondary_terrain_matches_the_retail_floors() {
        let mut changed = 0;
        for &(grid_y, std3, std5, ponds, entry, spawn) in SECONDARY_ROWS {
            let what = format!("{std3} {ponds:?}");
            let (mut floor, grid, mut rng) = floor_before_features(grid_y, std3, std5);
            generate_extra_hallways(&mut floor, &grid, GridMode::LeftHalf, 5, &mut rng);
            reset_inner_boundary_tile_rows(&mut floor);
            ensure_impassable_tiles_are_walls(&mut floor);
            finalize_junctions(&mut floor);
            assert_eq!((rng.state(), tiles_fnv1a(&floor)), entry, "{what}: entry");
            generate_secondary_terrain(
                &mut floor,
                u8::from(ponds.is_some()),
                ponds.unwrap_or(0),
                &mut rng,
            );
            changed += usize::from(tiles_fnv1a(&floor) != entry.1);
            rng.int(100);
            assert_eq!((rng.state(), tiles_fnv1a(&floor)), spawn, "{what}: spawn");
        }
        assert!(changed > 10, "{changed}");
    }

}
