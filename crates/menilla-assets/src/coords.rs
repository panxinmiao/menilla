//! Pinned benilla placement basis, shared by resource preparation and world hosts.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use glam::{Mat3, Quat, Vec3};

fn basis() -> Quat {
    Quat::from_mat3(&Mat3::from_cols(
        Vec3::new(0., 0., -1.),
        Vec3::new(-1., 0., 0.),
        Vec3::new(0., 1., 0.),
    ))
}

/// MDDF/MODF createPlacementMatrix, conjugated into the baked mesh basis.
/// Preserve upstream's product without an extra normalization.
pub fn placement_rotation(rotation_deg: [f32; 3]) -> Quat {
    use std::f32::consts::{FRAC_PI_2, PI};
    let [rx, ry, rz] = rotation_deg.map(f32::to_radians);
    let in_wow = Quat::from_rotation_x(FRAC_PI_2)
        * Quat::from_rotation_y(ry - PI)
        * Quat::from_rotation_z(-rx)
        * Quat::from_rotation_x(rz - FRAC_PI_2);
    let basis = basis();
    basis * in_wow * basis.inverse()
}

/// MODD carries a full quaternion, normalized after basis conjugation upstream.
pub fn wow_rotation(orientation: [f32; 4]) -> Quat {
    let basis = basis();
    (basis * Quat::from_array(orientation) * basis.inverse()).normalize()
}

/// Region-local render position. Both operands stay in source yards until subtraction.
pub fn local_position(position: [f32; 3], origin: [f32; 3]) -> Vec3 {
    crate::wow_to_myth([
        position[0] - origin[0],
        position[1] - origin[1],
        position[2] - origin[2],
    ])
}
