//! Voxel DDA ray cast for the block outline and block picking.
//!
//! Amanatides–Woo traversal: walk the grid one cell at a time in the
//! dominant axis order, stopping at the first solid block. The result
//! carries the hit block, the face that was entered, and the exact cursor
//! position inside that block, which is what `use_item_on` needs.

use glam::{IVec3, Vec3};

use crate::mesher::BlockTable;

/// One ray-cast hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    /// Coordinates of the block that was hit.
    pub block: IVec3,
    /// Face of the hit block that was entered: 0 = -Y (down), 1 = +Y (up),
    /// 2 = -Z (north), 3 = +Z (south), 4 = -X (west), 5 = +X (east). This
    /// is the `face` value the protocol uses.
    pub face: u8,
    /// Hit point in world space.
    pub point: Vec3,
    /// Hit point relative to the block's minimum corner, in 0..1.
    pub cursor: Vec3,
    /// Distance along the ray.
    pub distance: f32,
}

/// Ray-casts through solid blocks.
///
/// Returns `None` when the ray reaches `max_distance` without hitting a
/// non-air block. Unknown states count as air, matching the mesher.
pub fn cast(
    table: &BlockTable,
    block_at: impl Fn(i32, i32, i32) -> i32,
    origin: Vec3,
    direction: Vec3,
    max_distance: f32,
) -> Option<RayHit> {
    let direction = direction.normalize_or_zero();
    if direction == Vec3::ZERO || max_distance <= 0.0 {
        return None;
    }

    // The ray starts inside the block containing the origin; if that block
    // is solid, report it immediately with the face the camera is looking
    // from.
    let start = origin.floor().as_ivec3();
    if !table.is_air(block_at(start.x, start.y, start.z)) {
        let face = opposite_face(direction);
        return Some(RayHit {
            block: start,
            face,
            point: origin,
            cursor: (origin - start.as_vec3()).clamp(Vec3::ZERO, Vec3::ONE),
            distance: 0.0,
        });
    }

    let mut cell = start;
    let step = IVec3::new(
        if direction.x > 0.0 { 1 } else { -1 },
        if direction.y > 0.0 { 1 } else { -1 },
        if direction.z > 0.0 { 1 } else { -1 },
    );

    // Distance along the ray to the next boundary on each axis, and the
    // per-cell travel distance. Infinite when the ray is axis-parallel.
    let mut t_max = Vec3::splat(f32::INFINITY);
    let mut t_delta = Vec3::splat(f32::INFINITY);
    for axis in 0..3 {
        let d = direction[axis];
        if d.abs() > 1e-8 {
            let start_f = origin[axis];
            let boundary = if d > 0.0 {
                (cell[axis] + 1) as f32
            } else {
                cell[axis] as f32
            };
            t_max[axis] = (boundary - start_f) / d;
            t_delta[axis] = (1.0 / d).abs();
        }
    }

    loop {
        // Advance along the axis with the nearest boundary.
        let axis = if t_max.x <= t_max.y && t_max.x <= t_max.z {
            0
        } else if t_max.y <= t_max.z {
            1
        } else {
            2
        };
        let t = t_max[axis];
        if !t.is_finite() || t > max_distance {
            return None;
        }
        t_max[axis] += t_delta[axis];
        cell[axis] += step[axis];
        let entered = face_of_step(axis, step[axis]);

        let point = origin + direction * t;
        if !table.is_air(block_at(cell.x, cell.y, cell.z)) {
            let cursor = (point - cell.as_vec3()).clamp(Vec3::ZERO, Vec3::ONE);
            return Some(RayHit {
                block: cell,
                face: entered,
                point,
                cursor,
                distance: t,
            });
        }
    }
}

/// Face entered when stepping one block along `axis` in `direction`.
fn face_of_step(axis: usize, direction: i32) -> u8 {
    match (axis, direction > 0) {
        (0, true) => 4,  // entered through the -X face
        (0, false) => 5, // +X face
        (1, true) => 0,  // -Y face
        (1, false) => 1, // +Y face
        (2, true) => 2,  // -Z face
        (_, _) => 3,     // +Z face
    }
}

/// Face a camera at `direction` is looking at when already inside a block.
fn opposite_face(direction: Vec3) -> u8 {
    let abs = direction.abs();
    if abs.x >= abs.y && abs.x >= abs.z {
        if direction.x > 0.0 {
            4
        } else {
            5
        }
    } else if abs.y >= abs.z {
        if direction.y > 0.0 {
            0
        } else {
            1
        }
    } else if direction.z > 0.0 {
        2
    } else {
        3
    }
}

/// Normal of a protocol face id.
pub fn face_normal(face: u8) -> IVec3 {
    match face {
        0 => IVec3::NEG_Y,
        1 => IVec3::Y,
        2 => IVec3::NEG_Z,
        3 => IVec3::Z,
        4 => IVec3::NEG_X,
        _ => IVec3::X,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STONE: i32 = 1;

    fn table() -> BlockTable {
        BlockTable::from_pairs(&[(STONE, "minecraft:stone")])
    }

    /// A 16×16×16 solid platform at y = 0 plus one block at (0, 1, 0).
    fn block_at(x: i32, y: i32, z: i32) -> i32 {
        if y < 0 {
            return STONE;
        }
        if y == 0 {
            return STONE;
        }
        if x == 0 && y == 1 && z == 0 {
            return STONE;
        }
        0
    }

    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-3, "{a} != {b}");
    }

    #[test]
    fn straight_down_hits_the_top_face() {
        let hit = cast(
            &table(),
            block_at,
            Vec3::new(0.5, 3.0, 0.5),
            Vec3::NEG_Y,
            10.0,
        )
        .expect("hit");
        assert_eq!(hit.block, IVec3::new(0, 1, 0));
        assert_eq!(hit.face, 1, "entered through the +Y (top) face");
        approx(hit.point.y, 2.0);
        approx(hit.cursor.y, 1.0);
        approx(hit.distance, 1.0);
    }

    #[test]
    fn sideways_ray_hits_the_expected_side_face() {
        // Looking west (-X) at the block at (0, 1, 0).
        let hit = cast(
            &table(),
            block_at,
            Vec3::new(4.5, 1.5, 0.5),
            Vec3::NEG_X,
            10.0,
        )
        .expect("hit");
        assert_eq!(hit.block, IVec3::new(0, 1, 0));
        assert_eq!(hit.face, 5, "entered through the +X (east) face");
        approx(hit.cursor.x, 1.0);
        approx(hit.cursor.y, 0.5);
    }

    #[test]
    fn diagonal_ray_walks_the_grid() {
        let hit = cast(
            &table(),
            block_at,
            Vec3::new(-2.5, 3.5, -2.5),
            Vec3::new(1.0, -1.0, 1.0),
            20.0,
        )
        .expect("hit");
        // First solid cell along the diagonal is the platform's top face
        // or the pillar; either way it must be solid and cursor inside.
        assert!(!table().is_air(block_at(hit.block.x, hit.block.y, hit.block.z)));
        assert!(hit.cursor.cmpge(Vec3::ZERO).all() && hit.cursor.cmple(Vec3::ONE).all());
        assert!(hit.distance > 0.0);
    }

    #[test]
    fn a_ray_into_open_air_misses() {
        let miss = cast(
            &table(),
            block_at,
            Vec3::new(0.5, 100.0, 0.5),
            Vec3::new(0.0, 1.0, 0.0),
            32.0,
        );
        assert!(miss.is_none());
    }

    #[test]
    fn a_short_ray_stops_before_the_block() {
        let miss = cast(
            &table(),
            block_at,
            Vec3::new(0.5, 5.0, 0.5),
            Vec3::NEG_Y,
            1.0,
        );
        assert!(miss.is_none(), "block top is 3 blocks away");
    }

    #[test]
    fn starting_inside_a_block_reports_it_with_zero_distance() {
        let hit = cast(
            &table(),
            block_at,
            Vec3::new(0.5, 0.5, 0.5),
            Vec3::NEG_Y,
            5.0,
        )
        .expect("hit");
        assert_eq!(hit.block, IVec3::ZERO);
        approx(hit.distance, 0.0);
        // Looking down from inside the block hits its top (+Y) face.
        assert_eq!(hit.face, 1);
    }

    #[test]
    fn face_normals_round_trip() {
        for face in 0..6u8 {
            let normal = face_normal(face);
            assert_eq!(normal.abs().element_sum(), 1);
        }
        assert_eq!(face_normal(1), IVec3::Y);
        assert_eq!(face_normal(4), IVec3::NEG_X);
    }
}
