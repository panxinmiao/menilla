//! The original `benilla-assets/src/coords.rs` placement basis, with Myth types.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use myth::prelude::*;

pub fn placement_rotation(rotation_deg: [f32; 3]) -> Quat {
    use std::f32::consts::{FRAC_PI_2, PI};
    let [rx, ry, rz] = rotation_deg.map(f32::to_radians);
    let in_wow = Quat::from_rotation_x(FRAC_PI_2)
        * Quat::from_rotation_y(ry - PI)
        * Quat::from_rotation_z(-rx)
        * Quat::from_rotation_x(rz - FRAC_PI_2);
    let basis = Quat::from_mat3(&Mat3::from_cols(
        Vec3::new(0., 0., -1.),
        Vec3::new(-1., 0., 0.),
        Vec3::new(0., 1., 0.),
    ));
    basis * in_wow * basis.inverse()
}

pub fn wow_rotation(q: [f32; 4]) -> Quat {
    let basis = Quat::from_mat3(&Mat3::from_cols(
        Vec3::new(0., 0., -1.),
        Vec3::new(-1., 0., 0.),
        Vec3::new(0., 1., 0.),
    ));
    (basis * Quat::from_array(q) * basis.inverse()).normalize()
}
