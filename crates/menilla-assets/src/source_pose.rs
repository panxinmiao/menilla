//! Source channel sampling and original-parent composition, before flat Myth joints.
//! Shared by loader preparation, world units, equipment and placed props.
//! Adapted from pinned benilla rig_anim/pose.rs, rig_palette and creature_anim/twist.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use anyhow::{bail, Result};
use benilla_formats::{GlobalSeqBone, ModelAnimation, Skeleton};
use benilla_formats::{GlobalSeqChannel, ParentArm, ParentBasis};
use glam::{Affine3A, Mat3, Mat4, Quat, Vec3, Vec4};

#[derive(Clone)]
pub struct Local {
    bind: Vec3,
    translation: Option<(Vec3, f32)>,
    rotation: Option<(Quat, f32)>,
    scale: Option<(Vec3, f32)>,
}
impl Local {
    pub fn empty(&self) -> Self {
        Self {
            bind: self.bind,
            translation: None,
            rotation: None,
            scale: None,
        }
    }

    pub fn keep_unkeyed(&mut self, previous: &Self) {
        self.translation = self.translation.or(previous.translation);
        self.rotation = self.rotation.or(previous.rotation);
        self.scale = self.scale.or(previous.scale);
    }

    pub fn rotation(&self) -> Quat {
        self.rotation.map_or(Quat::IDENTITY, |r| r.0)
    }
    pub fn accumulate_rotation(&mut self, rotation: Quat, weight: f32) {
        fold_quat(&mut self.rotation, Some(rotation), weight);
    }

    pub fn accumulate(&mut self, other: &Self, weight: f32) {
        fold_vec(
            &mut self.translation,
            other.translation.map(|x| x.0),
            weight,
        );
        fold_quat(&mut self.rotation, other.rotation.map(|x| x.0), weight);
        fold_vec(&mut self.scale, other.scale.map(|x| x.0), weight);
    }
}

/// PosePost from creature_anim/twist.rs. Fresh animated locals are supplied each
/// frame, so the source's base/last_out guard is structural: twist never feeds
/// the next frame's animation input. Source Z maps to Myth world Y.
pub fn apply_twist(skeleton: &Skeleton, locals: &mut [Local], gap: f32) {
    apply_twist_with_mount(skeleton, locals, gap, false);
}

/// Pinned creature_anim/twist::armed_shares: mounting disarms only SpineLow;
/// Head keeps its residual share. Fresh source locals restore a zeroed channel.
pub fn apply_twist_with_mount(skeleton: &Skeleton, locals: &mut [Local], gap: f32, mounted: bool) {
    let (spine, head) = twist_shares(gap);
    let spine = if mounted { 0. } else { spine };
    for (key, angle) in [(4, spine), (6, head)] {
        let Some(bone) = skeleton.bones.iter().position(|b| b.key_bone == key) else {
            continue;
        };
        if angle == 0. {
            continue;
        }
        let base = locals[bone].rotation();
        let mut g = base;
        let mut parent = skeleton.bones[bone].parent;
        while let Ok(i) = usize::try_from(parent) {
            g = locals[i].rotation() * g;
            parent = skeleton.bones[i].parent;
        }
        let out = (base * Quat::from_axis_angle(g.inverse() * Vec3::Z, angle)).normalize();
        locals[bone].rotation = Some((out, 1.));
    }
}

pub fn twist_shares(gap: f32) -> (f32, f32) {
    use std::f32::consts::FRAC_PI_4;
    let spine = (gap * 0.5).clamp(-FRAC_PI_4, FRAC_PI_4);
    (spine, (gap - spine).clamp(-FRAC_PI_4, FRAC_PI_4))
}
fn fold_vec(acc: &mut Option<(Vec3, f32)>, value: Option<Vec3>, weight: f32) {
    if let Some(value) = value {
        *acc = Some(match *acc {
            Some((previous, total)) => (
                previous.lerp(value, weight / (total + weight)),
                total + weight,
            ),
            None => (value, weight),
        });
    }
}
fn fold_quat(acc: &mut Option<(Quat, f32)>, value: Option<Quat>, weight: f32) {
    if let Some(value) = value {
        *acc = Some(match *acc {
            Some((previous, total)) => (
                previous.slerp(value, weight / (total + weight)).normalize(),
                total + weight,
            ),
            None => (value, weight),
        });
    }
}
pub fn sample_locals(skeleton: &Skeleton, animation: &ModelAnimation, time: f32) -> Vec<Local> {
    // Keep the first source track for each bone, including an empty track.
    // Sampling still follows skeleton order; malformed out-of-range records
    // remain invisible just as they were to the per-bone linear search.
    let mut tracks = vec![None; skeleton.bones.len()];
    for track in &animation.bones {
        if let Some(slot) = tracks.get_mut(usize::from(track.bone)) {
            if slot.is_none() {
                *slot = Some(track);
            }
        }
    }
    skeleton
        .bones
        .iter()
        .enumerate()
        .map(|(i, bone)| {
            let parent_pivot = usize::try_from(bone.parent)
                .ok()
                .and_then(|p| skeleton.bones.get(p))
                .map_or(Vec3::ZERO, |p| Vec3::from_array(p.pivot));
            let track = tracks[i];
            Local {
                bind: Vec3::from_array(bone.pivot) - parent_pivot,
                translation: track
                    .filter(|t| !t.translation.is_empty())
                    .map(|t| (vec_at(&t.translation, time), 1.)),
                rotation: track
                    .filter(|t| !t.rotation.is_empty())
                    .map(|t| (quat_at(&t.rotation, time), 1.)),
                scale: track
                    .filter(|t| !t.scale.is_empty())
                    .map(|t| (vec_at(&t.scale, time), 1.)),
            }
        })
        .collect()
}
pub fn rest_locals(skeleton: &Skeleton) -> Vec<Local> {
    skeleton
        .bones
        .iter()
        .map(|bone| {
            let parent = usize::try_from(bone.parent)
                .ok()
                .and_then(|p| skeleton.bones.get(p))
                .map_or(Vec3::ZERO, |p| Vec3::from_array(p.pivot));
            Local {
                bind: Vec3::from_array(bone.pivot) - parent,
                translation: None,
                rotation: None,
                scale: None,
            }
        })
        .collect()
}
pub fn apply_globals(locals: &mut [Local], globals: &[GlobalSeqBone], time: impl Into<f64>) {
    let time = time.into();
    for global in globals {
        let Some(local) = locals.get_mut(global.bone as usize) else {
            continue;
        };
        if let Some(ch) = global.translation.as_ref().filter(|ch| !ch.keys.is_empty()) {
            local.translation = Some((global_vec(ch, time), 1.));
        }
        if let Some(ch) = global.scale.as_ref().filter(|ch| !ch.keys.is_empty()) {
            local.scale = Some((global_vec(ch, time), 1.));
        }
        if let Some(ch) = &global.rotation {
            let keys: Vec<_> = ch
                .keys
                .iter()
                .map(|(t, v)| (*t as f32 / 1000., *v))
                .collect();
            if !keys.is_empty() {
                local.rotation = Some((quat_at(&keys, global_time(ch.period_ms, time)), 1.));
            }
        }
    }
}
pub fn compose(skeleton: &Skeleton, locals: &[Local]) -> Result<Vec<Mat4>> {
    compose_with_view(skeleton, locals, None)
}

/// Apply the source parent-arm law, then camera facing, before composing each
/// descendant. Facing must participate in the source hierarchy, not patch only
/// the final imported bone after its children's matrices have been computed.
pub fn compose_with_view(
    skeleton: &Skeleton,
    locals: &[Local],
    view: Option<(Affine3A, Affine3A)>,
) -> Result<Vec<Mat4>> {
    let view = view.map(|(root, camera)| {
        let to_world = Mat4::from(root) * basis();
        (
            to_world,
            to_world.inverse(),
            basis().inverse(),
            basis(),
            camera.to_scale_rotation_translation().1,
        )
    });
    let mut pose = Vec::with_capacity(locals.len());
    for (i, (bone, local)) in skeleton.bones.iter().zip(locals).enumerate() {
        let parent = usize::try_from(bone.parent)
            .ok()
            .filter(|&parent| parent < i)
            .map_or(Mat4::IDENTITY, |p| pose[p]);
        let parent = bone
            .parent_arm
            .map_or(parent, |arm| parent_override(arm, parent, local.bind));
        let mut matrix = parent
            * Mat4::from_scale_rotation_translation(
                local.scale.map_or(Vec3::ONE, |x| x.0),
                local.rotation.map_or(Quat::IDENTITY, |x| x.0),
                local.bind + local.translation.map_or(Vec3::ZERO, |x| x.0),
            );
        if let (Some(kind), Some((to_world, from_world, ci, c, camera))) = (bone.billboard, view) {
            let (scale, rotation, position) =
                (to_world * matrix * ci).to_scale_rotation_translation();
            let facing = crate::billboard::billboard_basis(
                kind,
                rotation,
                camera * -Vec3::Z,
                camera * Vec3::X,
                camera * Vec3::Y,
            );
            matrix =
                from_world * Mat4::from_scale_rotation_translation(scale, facing, position) * c;
        }
        if !matrix.is_finite() {
            bail!("source mixed bone {i} nonfinite");
        }
        pose.push(matrix);
    }
    Ok(pose)
}
fn parent_override(arm: ParentArm, parent: Mat4, pivot: Vec3) -> Mat4 {
    let p = Mat3::from_mat4(parent);
    let cols = [p.x_axis, p.y_axis, p.z_axis];
    let basis = match arm.basis {
        ParentBasis::Keep => p,
        ParentBasis::UnitNormalize => Mat3::from_cols(
            cols[0].normalize_or_zero(),
            cols[1].normalize_or_zero(),
            cols[2].normalize_or_zero(),
        ),
        ParentBasis::RootDirection => Mat3::from_diagonal(Vec3::new(
            cols[0].length(),
            cols[1].length(),
            cols[2].length(),
        )),
        ParentBasis::RootBasis => Mat3::IDENTITY,
    };
    let translation = if arm.ignore_translate {
        Vec3::ZERO
    } else {
        parent.transform_point3(pivot) - basis * pivot
    };
    Mat4::from_cols(
        basis.x_axis.extend(0.),
        basis.y_axis.extend(0.),
        basis.z_axis.extend(0.),
        translation.extend(1.),
    )
}
fn bracket<const N: usize>(keys: &[(f32, [f32; N])], time: f32) -> ([f32; N], [f32; N], f32) {
    if keys.len() == 1 || time <= keys[0].0 {
        return (keys[0].1, keys[0].1, 0.);
    }
    let end = keys.partition_point(|(t, _)| *t <= time);
    if end >= keys.len() {
        let v = keys[keys.len() - 1].1;
        return (v, v, 0.);
    }
    let (a, b) = (&keys[end - 1], &keys[end]);
    (
        a.1,
        b.1,
        ((time - a.0) / (b.0 - a.0).max(1e-8)).clamp(0., 1.),
    )
}
fn vec_at(keys: &[(f32, [f32; 3])], time: f32) -> Vec3 {
    let (a, b, t) = bracket(keys, time);
    Vec3::from_array(a).lerp(Vec3::from_array(b), t)
}
fn quat_at(keys: &[(f32, [f32; 4])], time: f32) -> Quat {
    let (a, b, t) = bracket(keys, time);
    let normalized = |q| {
        let q = Quat::from_array(q);
        if q.length_squared() > 1e-10 {
            q.normalize()
        } else {
            Quat::IDENTITY
        }
    };
    normalized(a).slerp(normalized(b), t).normalize()
}
fn global_time(period: u32, time: f64) -> f32 {
    (time % f64::from((period as f32 / 1000.).max(1e-3))) as f32
}
fn global_vec(ch: &GlobalSeqChannel<[f32; 3]>, time: f64) -> Vec3 {
    let keys: Vec<_> = ch
        .keys
        .iter()
        .map(|(t, v)| (*t as f32 / 1000., *v))
        .collect();
    if keys.is_empty() {
        Vec3::ZERO
    } else {
        vec_at(&keys, global_time(ch.period_ms, time))
    }
}
pub fn basis() -> Mat4 {
    Mat4::from_cols(
        Vec4::new(0., 0., -1., 0.),
        Vec4::new(-1., 0., 0., 0.),
        Vec4::new(0., 1., 0., 0.),
        Vec4::W,
    )
}
// Zero scale is authored for invisible eyelids/attachments. Keep their frames
// finite, as the GLB importer does, instead of dividing by a zero matrix column.
pub fn decompose_safe(mat: Mat4, previous: Quat) -> (Vec3, Quat, Vec3) {
    let cols = [
        mat.x_axis.truncate(),
        mat.y_axis.truncate(),
        mat.z_axis.truncate(),
    ];
    let mut scales = [cols[0].length(), cols[1].length(), cols[2].length()];
    if scales.iter().all(|s| *s > 1e-8) {
        return mat.to_scale_rotation_translation();
    }
    let mut axes = [Vec3::X, Vec3::Y, Vec3::Z];
    let present: Vec<_> = (0..3).filter(|i| scales[*i] > 1e-8).collect();
    for &i in &present {
        axes[i] = cols[i] / scales[i];
    }
    let rotation = match present.as_slice() {
        [] => previous,
        [a, b] => {
            let missing = 3 - a - b;
            axes[missing] = match missing {
                0 => axes[1].cross(axes[2]),
                1 => axes[2].cross(axes[0]),
                _ => axes[0].cross(axes[1]),
            }
            .normalize_or_zero();
            Quat::from_mat3(&Mat3::from_cols(axes[0], axes[1], axes[2])).normalize()
        }
        [a] => {
            let next = (a + 1) % 3;
            let last = (a + 2) % 3;
            let candidate = Mat3::from_quat(previous).col(next);
            let projected = candidate - axes[*a] * candidate.dot(axes[*a]);
            axes[next] = if projected.length_squared() > 1e-8 {
                projected.normalize()
            } else {
                axes[*a].any_orthonormal_vector()
            };
            axes[last] = axes[*a].cross(axes[next]).normalize();
            Quat::from_mat3(&Mat3::from_cols(axes[0], axes[1], axes[2])).normalize()
        }
        _ => unreachable!(),
    };
    for scale in &mut scales {
        if *scale < 1e-8 {
            *scale = 0.;
        }
    }
    (Vec3::from_array(scales), rotation, mat.w_axis.truncate())
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::{BoneKeys, SkeletonBone};

    #[test]
    fn sparse_unordered_tracks_keep_first_record_and_missing_bind_pose() {
        let skeleton = Skeleton {
            bones: [(-1, [1., 0., 0.]), (0, [3., 0., 0.]), (1, [3., 2., 0.])]
                .map(|(parent, pivot)| SkeletonBone {
                    parent,
                    pivot,
                    key_bone: -1,
                    billboard: None,
                    parent_arm: None,
                })
                .to_vec(),
        };
        let track = |bone, translation| BoneKeys {
            bone,
            translation,
            rotation: vec![],
            scale: vec![],
        };
        let animation = ModelAnimation {
            anim_id: 0,
            seq_index: 0,
            start_ms: 0,
            end_ms: 1000,
            duration: 1.,
            looping: true,
            move_speed: 0.,
            blend_time: 0.,
            bounds_center: [0.; 3],
            bounds_radius: 0.,
            bounds_min: [0.; 3],
            bounds_max: [0.; 3],
            frequency: 1,
            min_replay: 1,
            max_replay: 1,
            bones: vec![
                track(1, vec![(0., [0., 2., 0.]), (1., [0., 6., 0.])]),
                track(0, vec![]),
                track(99, vec![(0., [999.; 3])]),
                track(1, vec![(0., [0., 99., 0.])]),
                track(0, vec![(0., [99.; 3])]),
            ],
            events: vec![],
        };
        let models = compose(&skeleton, &sample_locals(&skeleton, &animation, 0.25)).unwrap();
        assert_eq!(models[0].w_axis.truncate(), Vec3::new(1., 0., 0.));
        assert_eq!(models[1].w_axis.truncate(), Vec3::new(3., 3., 0.));
        assert_eq!(models[2].w_axis.truncate(), Vec3::new(3., 5., 0.));
    }
}
