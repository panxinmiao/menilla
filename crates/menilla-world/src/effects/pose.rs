//! CPU M2 palette and authored-key adapters; no Bevy and no gameplay state.
//! Parent masks and pivot convention follow benilla rig_palette and the existing importer.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use benilla_formats::{
    BillboardKind, GlobalSeqBone, KeyAnim, ModelAnimation, ParentArm, ParentBasis, Skeleton,
};
use myth::prelude::{Mat3, Mat4, Quat, Vec3};

pub fn basis() -> Mat4 {
    Mat4::from_cols(
        Vec3::NEG_Z.extend(0.),
        Vec3::NEG_X.extend(0.),
        Vec3::Y.extend(0.),
        Vec3::ZERO.extend(1.),
    )
}

fn vec_sample(keys: &[(f32, [f32; 3])], time: f32, default: Vec3) -> Vec3 {
    let Some(first) = keys.first() else {
        return default;
    };
    if time <= first.0 {
        return Vec3::from(first.1);
    }
    let end = keys.partition_point(|(t, _)| *t <= time);
    if end >= keys.len() {
        return Vec3::from(keys.last().unwrap().1);
    }
    let (a, b) = (&keys[end - 1], &keys[end]);
    Vec3::from(a.1).lerp(
        Vec3::from(b.1),
        ((time - a.0) / (b.0 - a.0).max(1e-8)).clamp(0., 1.),
    )
}
fn quat_sample(keys: &[(f32, [f32; 4])], time: f32) -> Quat {
    let Some(first) = keys.first() else {
        return Quat::IDENTITY;
    };
    let q = |v: [f32; 4]| {
        let q = Quat::from_array(v);
        if q.length_squared() > 1e-10 {
            q.normalize()
        } else {
            Quat::IDENTITY
        }
    };
    if time <= first.0 {
        return q(first.1);
    }
    let end = keys.partition_point(|(t, _)| *t <= time);
    if end >= keys.len() {
        return q(keys.last().unwrap().1);
    }
    let (a, b) = (&keys[end - 1], &keys[end]);
    q(a.1).slerp(q(b.1), ((time - a.0) / (b.0 - a.0).max(1e-8)).clamp(0., 1.))
}
fn parent_override(arm: ParentArm, parent: Mat4, pivot: Vec3) -> Mat4 {
    let p = Mat3::from_mat4(parent);
    let c = [p.x_axis, p.y_axis, p.z_axis];
    let m = match arm.basis {
        ParentBasis::Keep => p,
        ParentBasis::UnitNormalize => Mat3::from_cols(
            c[0].normalize_or_zero(),
            c[1].normalize_or_zero(),
            c[2].normalize_or_zero(),
        ),
        ParentBasis::RootDirection => {
            Mat3::from_diagonal(Vec3::new(c[0].length(), c[1].length(), c[2].length()))
        }
        ParentBasis::RootBasis => Mat3::IDENTITY,
    };
    let t = if arm.ignore_translate {
        Vec3::ZERO
    } else {
        parent.transform_point3(pivot) - m * pivot
    };
    Mat4::from_cols(
        m.x_axis.extend(0.),
        m.y_axis.extend(0.),
        m.z_axis.extend(0.),
        t.extend(1.),
    )
}

/// Output matrices deform original raw M2 vertices (rest palette is identity).
#[allow(clippy::too_many_arguments)] // Bone tracks use both clip/global clocks; billboards also require the live view.
pub fn palette(
    skeleton: &Skeleton,
    globals: &[GlobalSeqBone],
    animation: Option<&ModelAnimation>,
    time: f32,
    age: f32,
    world: Mat4,
    eye: Vec3,
    target: Vec3,
) -> Vec<Mat4> {
    let mut posed = Vec::with_capacity(skeleton.bones.len());
    let inverse = (world * basis()).inverse();
    let forward = inverse
        .transform_vector3(eye - target)
        .normalize_or(Vec3::X);
    let right = inverse
        .transform_vector3((target - eye).normalize_or(Vec3::NEG_Z).cross(Vec3::Y))
        .normalize_or(Vec3::Y);
    let up = forward.cross(right).normalize_or(Vec3::Z);
    for (i, bone) in skeleton.bones.iter().enumerate() {
        let parent_index = usize::try_from(bone.parent).ok().filter(|p| *p < i);
        let parent_pivot = parent_index.map_or(Vec3::ZERO, |p| Vec3::from(skeleton.bones[p].pivot));
        let pivot = Vec3::from(bone.pivot);
        let bind = pivot - parent_pivot;
        let mut t = Vec3::ZERO;
        let mut r = Quat::IDENTITY;
        let mut s = Vec3::ONE;
        if let Some(keys) = animation.and_then(|a| a.bones.iter().find(|b| b.bone as usize == i)) {
            t = vec_sample(&keys.translation, time, Vec3::ZERO);
            r = quat_sample(&keys.rotation, time);
            s = vec_sample(&keys.scale, time, Vec3::ONE);
        }
        if let Some(g) = globals.iter().find(|g| g.bone as usize == i) {
            if let Some(ch) = &g.translation {
                let keys = ch
                    .keys
                    .iter()
                    .map(|(t, v)| (*t as f32 / 1000., *v))
                    .collect::<Vec<_>>();
                t = vec_sample(
                    &keys,
                    age.rem_euclid((ch.period_ms as f32 / 1000.).max(0.001)),
                    t,
                );
            }
            if let Some(ch) = &g.scale {
                let keys = ch
                    .keys
                    .iter()
                    .map(|(t, v)| (*t as f32 / 1000., *v))
                    .collect::<Vec<_>>();
                s = vec_sample(
                    &keys,
                    age.rem_euclid((ch.period_ms as f32 / 1000.).max(0.001)),
                    s,
                );
            }
            if let Some(ch) = &g.rotation {
                let keys = ch
                    .keys
                    .iter()
                    .map(|(t, v)| (*t as f32 / 1000., *v))
                    .collect::<Vec<_>>();
                r = quat_sample(
                    &keys,
                    age.rem_euclid((ch.period_ms as f32 / 1000.).max(0.001)),
                );
            }
        }
        let parent = parent_index.map_or(Mat4::IDENTITY, |p| posed[p]);
        let parent = bone
            .parent_arm
            .map_or(parent, |a| parent_override(a, parent, bind));
        let mut matrix = parent * Mat4::from_scale_rotation_translation(s, r, bind + t);
        if let Some(kind) = bone.billboard {
            let lengths = Vec3::new(
                matrix.x_axis.truncate().length(),
                matrix.y_axis.truncate().length(),
                matrix.z_axis.truncate().length(),
            );
            let (x, y, z) = match kind {
                BillboardKind::Spherical => (forward, right, up),
                BillboardKind::LockZ => {
                    let z = matrix.z_axis.truncate().normalize_or(Vec3::Z);
                    let y = z.cross(forward).normalize_or(Vec3::Y);
                    (y.cross(z).normalize_or(Vec3::X), y, z)
                }
                BillboardKind::LockY => {
                    let y = matrix.y_axis.truncate().normalize_or(Vec3::Y);
                    let x = (-forward).cross(y).normalize_or(forward);
                    (x, y, x.cross(y).normalize_or(Vec3::Z))
                }
                BillboardKind::LockX => {
                    let x = matrix.x_axis.truncate().normalize_or(Vec3::X);
                    let z = (-forward).cross(x).normalize_or(up);
                    (x, z.cross(x).normalize_or(Vec3::Y), z)
                }
            };
            matrix = Mat4::from_cols(
                (x * lengths.x).extend(0.),
                (y * lengths.y).extend(0.),
                (z * lengths.z).extend(0.),
                matrix.w_axis,
            );
        }
        posed.push(matrix);
    }
    posed
        .into_iter()
        .zip(&skeleton.bones)
        .map(|(m, b)| m * Mat4::from_translation(-Vec3::from(b.pivot)))
        .collect()
}

pub fn sample_key<const N: usize>(
    key: &KeyAnim<[f32; N]>,
    time: f32,
    age: f64,
    identity: [f32; N],
) -> [f32; N] {
    let Some(&(start, first)) = key.keys.first() else {
        return identity;
    };
    if key.period <= 0. || key.keys.len() == 1 {
        return first;
    }
    let clock = key.clock(time, age);
    let t = if key.wrap {
        clock.rem_euclid(key.period)
    } else {
        clock.clamp(0., key.period)
    };
    if t <= start {
        return first;
    }
    let n = key.keys.partition_point(|(kt, _)| *kt <= t);
    let a = key.keys[n.saturating_sub(1)];
    if key.step || n >= key.keys.len() {
        return a.1;
    }
    let b = key.keys[n];
    let f = ((t - a.0) / (b.0 - a.0).max(1e-8)).clamp(0., 1.);
    std::array::from_fn(|c| a.1[c] + (b.1[c] - a.1[c]) * f)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raw_m2_basis_is_right_handed() {
        let b = basis();
        assert!((b.determinant() - 1.).abs() < 1e-6);
        assert_eq!(
            b.transform_point3(Vec3::new(1., 2., 3.)),
            Vec3::new(-2., 3., -1.)
        );
    }
    #[test]
    fn keyed_uv_step_and_clamp_keep_authored_end() {
        let mut key = KeyAnim {
            period: 1.,
            step: false,
            wrap: false,
            gseq: false,
            keys: vec![(0., [0., 0.]), (1., [2., 4.])],
        };
        assert_eq!(sample_key(&key, 0.5, 0., [0.; 2]), [1., 2.]);
        assert_eq!(sample_key(&key, 3., 0., [0.; 2]), [2., 4.]);
        key.step = true;
        assert_eq!(sample_key(&key, 0.5, 0., [0.; 2]), [0., 0.]);
    }

    #[test]
    fn rest_palette_keeps_vertices_in_place_for_parented_pivots() {
        use benilla_formats::SkeletonBone;
        let bone = |parent, pivot| SkeletonBone {
            parent,
            pivot,
            key_bone: -1,
            billboard: None,
            parent_arm: None,
        };
        let skeleton = Skeleton {
            bones: vec![bone(-1, [1., 2., 3.]), bone(0, [4., 2., 5.])],
        };
        let palette = palette(
            &skeleton,
            &[],
            None,
            0.,
            0.,
            Mat4::IDENTITY,
            Vec3::new(8., 4., 12.),
            Vec3::ZERO,
        );
        for matrix in palette {
            assert!(matrix.abs_diff_eq(Mat4::IDENTITY, 1e-6));
        }
    }
}
