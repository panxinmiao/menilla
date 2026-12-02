//! Source channel sampling and original-parent composition, before flat Myth joints.
//! Shared by loader preparation, world units, equipment and placed props.
//! Adapted from pinned benilla rig_anim/pose.rs, rig_palette and creature_anim/twist.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use anyhow::{bail, Result};
use benilla_formats::{BoneKeys, GlobalSeqBone, ModelAnimation, Skeleton};
use benilla_formats::{GlobalSeqChannel, ParentArm, ParentBasis};
use glam::{Affine3A, Mat3, Mat4, Quat, Vec3, Vec4};
use std::{
    collections::{btree_map::Entry, BTreeMap},
    sync::Arc,
};

#[cfg_attr(test, derive(Debug, PartialEq))]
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
    let joints = twist_joints(skeleton);
    apply_joint_twist(skeleton, locals, gap, mounted, joints);
}

fn twist_joints(skeleton: &Skeleton) -> [Option<usize>; 2] {
    [4, 6].map(|key| skeleton.bones.iter().position(|bone| bone.key_bone == key))
}

fn apply_joint_twist(
    skeleton: &Skeleton,
    locals: &mut [Local],
    gap: f32,
    mounted: bool,
    joints: [Option<usize>; 2],
) {
    let (spine, head) = twist_shares(gap);
    let spine = if mounted { 0. } else { spine };
    for (joint, angle) in joints.into_iter().zip([spine, head]) {
        let Some(bone) = joint else { continue };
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
    let mut locals = rest_locals(skeleton);
    for i in keyed_tracks(locals.len(), animation) {
        let track = &animation.bones[i];
        let local = &mut locals[usize::from(track.bone)];
        *local = sample_track(local.bind, track, time);
    }
    locals
}

// The first key record owns its bone, even when the record is empty. Resolve
// malformed or duplicate records once and visit keyed bones in skeleton order.
fn keyed_tracks(bone_count: usize, clip: &ModelAnimation) -> impl Iterator<Item = usize> + '_ {
    let mut slots = vec![None; bone_count];
    for (i, track) in clip.bones.iter().enumerate() {
        if let Some(slot) = slots.get_mut(usize::from(track.bone)) {
            slot.get_or_insert(i);
        }
    }
    slots.into_iter().flatten().filter(move |&i| {
        let t = &clip.bones[i];
        !(t.translation.is_empty() && t.rotation.is_empty() && t.scale.is_empty())
    })
}

fn sample_track(bind: Vec3, track: &BoneKeys, time: f32) -> Local {
    Local {
        bind,
        translation: (!track.translation.is_empty())
            .then(|| (vec_at(&track.translation, time, |s| s), 1.)),
        rotation: (!track.rotation.is_empty()).then(|| (quat_at(&track.rotation, time, |s| s), 1.)),
        scale: (!track.scale.is_empty()).then(|| (vec_at(&track.scale, time, |s| s), 1.)),
    }
}

/// A driver's reusable bind pose and the sparse tracks it has actually played.
/// Raw sequences stay shared across actors and equipment appearances.
pub struct PoseSampler {
    rest: Vec<Local>,
    clips: Arc<Vec<Arc<ModelAnimation>>>,
    tracks: BTreeMap<usize, (usize, Vec<usize>)>,
    twist_joints: [Option<usize>; 2],
    has_billboard: bool,
    model: Vec<Mat4>,
}

impl PoseSampler {
    pub fn new(skeleton: &Skeleton, clips: Arc<Vec<Arc<ModelAnimation>>>) -> Self {
        Self {
            rest: rest_locals(skeleton),
            clips,
            tracks: BTreeMap::new(),
            twist_joints: twist_joints(skeleton),
            has_billboard: skeleton.bones.iter().any(|bone| bone.billboard.is_some()),
            model: Vec::new(),
        }
    }

    pub fn has_billboard(&self) -> bool {
        self.has_billboard
    }

    /// Compose this view of the bound skeleton into its reusable model matrices.
    /// Only SpineLow and Head can receive twist. Their original channels must
    /// seed the next frame even if the resulting pose is invalid.
    pub fn compose_animated(
        &mut self,
        skeleton: &Skeleton,
        locals: &mut [Local],
        gap: f32,
        mounted: bool,
        view: Option<(Affine3A, Affine3A)>,
    ) -> Result<&[Mat4]> {
        self.compose_animated_with_locals(skeleton, locals, gap, mounted, view, |_| {})
    }

    /// Expose the post-twist source local before composing with its parent.
    pub fn compose_animated_with_locals(
        &mut self,
        skeleton: &Skeleton,
        locals: &mut [Local],
        gap: f32,
        mounted: bool,
        view: Option<(Affine3A, Affine3A)>,
        local_matrix: impl FnMut(Mat4),
    ) -> Result<&[Mat4]> {
        if gap == 0. {
            compose_into(skeleton, locals, view, &mut self.model, local_matrix)?;
            return Ok(&self.model);
        }
        let original = self
            .twist_joints
            .map(|joint| joint.and_then(|i| locals[i].rotation));
        apply_joint_twist(skeleton, locals, gap, mounted, self.twist_joints);
        let result = compose_into(skeleton, locals, view, &mut self.model, local_matrix);
        for (joint, rotation) in self.twist_joints.into_iter().zip(original) {
            if let Some(i) = joint {
                locals[i].rotation = rotation;
            }
        }
        result?;
        Ok(&self.model)
    }

    pub fn reset(&self, locals: &mut Vec<Local>) {
        locals.clone_from(&self.rest);
    }

    /// Visit the admitted bone channels of a live sequence. Missing sequences return None.
    pub fn visit(
        &mut self,
        sequence: usize,
        time: f32,
        mask: Option<&[bool]>,
        mut apply: impl FnMut(usize, &Local),
    ) -> Option<()> {
        let (clip_index, keyed) = match self.tracks.entry(sequence) {
            Entry::Occupied(row) => row.into_mut(),
            Entry::Vacant(row) => {
                let i = self
                    .clips
                    .iter()
                    .position(|clip| clip.seq_index == sequence)?;
                row.insert((i, keyed_tracks(self.rest.len(), &self.clips[i]).collect()))
            }
        };
        let clip = &self.clips[*clip_index];
        for &i in keyed.iter() {
            let track = &clip.bones[i];
            let bone = usize::from(track.bone);
            if mask.is_some_and(|selected| !selected.get(bone).copied().unwrap_or(false)) {
                continue;
            }
            apply(bone, &sample_track(self.rest[bone].bind, track, time));
        }
        Some(())
    }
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
        if let Some(ch) = global.rotation.as_ref().filter(|ch| !ch.keys.is_empty()) {
            local.rotation = Some((
                quat_at(&ch.keys, global_time(ch.period_ms, time), key_seconds),
                1.,
            ));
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
    let mut pose = Vec::new();
    compose_into(skeleton, locals, view, &mut pose, |_| {})?;
    Ok(pose)
}

fn compose_into(
    skeleton: &Skeleton,
    locals: &[Local],
    view: Option<(Affine3A, Affine3A)>,
    pose: &mut Vec<Mat4>,
    mut local_matrix: impl FnMut(Mat4),
) -> Result<()> {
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
    pose.clear();
    pose.reserve(locals.len());
    for (i, (bone, local)) in skeleton.bones.iter().zip(locals).enumerate() {
        let parent = usize::try_from(bone.parent)
            .ok()
            .filter(|&parent| parent < i)
            .map_or(Mat4::IDENTITY, |p| pose[p]);
        let parent = bone
            .parent_arm
            .map_or(parent, |arm| parent_override(arm, parent, local.bind));
        let authored = Mat4::from_scale_rotation_translation(
            local.scale.map_or(Vec3::ONE, |x| x.0),
            local.rotation.map_or(Quat::IDENTITY, |x| x.0),
            local.bind + local.translation.map_or(Vec3::ZERO, |x| x.0),
        );
        local_matrix(authored);
        let mut matrix = parent * authored;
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
    Ok(())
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
fn bracket<T: Copy, const N: usize>(
    keys: &[(T, [f32; N])],
    time: f32,
    seconds: impl Fn(T) -> f32,
) -> ([f32; N], [f32; N], f32) {
    if keys.len() == 1 || time <= seconds(keys[0].0) {
        return (keys[0].1, keys[0].1, 0.);
    }
    let end = keys.partition_point(|(t, _)| seconds(*t) <= time);
    if end >= keys.len() {
        let v = keys[keys.len() - 1].1;
        return (v, v, 0.);
    }
    let (a, b) = (&keys[end - 1], &keys[end]);
    (
        a.1,
        b.1,
        ((time - seconds(a.0)) / (seconds(b.0) - seconds(a.0)).max(1e-8)).clamp(0., 1.),
    )
}
fn vec_at<T: Copy>(keys: &[(T, [f32; 3])], time: f32, seconds: impl Fn(T) -> f32) -> Vec3 {
    let (a, b, t) = bracket(keys, time, seconds);
    Vec3::from_array(a).lerp(Vec3::from_array(b), t)
}
fn quat_at<T: Copy>(keys: &[(T, [f32; 4])], time: f32, seconds: impl Fn(T) -> f32) -> Quat {
    let (a, b, t) = bracket(keys, time, seconds);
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
fn key_seconds(milliseconds: u32) -> f32 {
    milliseconds as f32 / 1000.
}
fn global_vec(ch: &GlobalSeqChannel<[f32; 3]>, time: f64) -> Vec3 {
    vec_at(&ch.keys, global_time(ch.period_ms, time), key_seconds)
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
    fn retained_animation_survives_twists_mount_changes_and_two_camera_views() {
        let mut skeleton = Skeleton {
            bones: [(-1, 4), (0, 6), (1, -1)]
                .map(|(parent, key_bone)| SkeletonBone {
                    parent,
                    key_bone,
                    pivot: [0., 0., 1.],
                    billboard: None,
                    parent_arm: None,
                })
                .to_vec(),
        };
        skeleton.bones[2].billboard = Some(benilla_formats::BillboardKind::Spherical);
        let mut sampler = PoseSampler::new(&skeleton, Arc::default());
        assert!(sampler.has_billboard());
        let mut animated = rest_locals(&skeleton);
        animated[0].accumulate_rotation(Quat::from_rotation_x(0.2), 0.75);
        let mut poses = Vec::new();
        for (gap, mounted, camera_yaw) in [
            (0., false, 0.),
            (1.3, false, 0.3),
            (1.3, true, 0.3),
            (1.3, true, 0.8),
            (0., false, 0.),
        ] {
            let before = animated.clone();
            let camera =
                Affine3A::from_rotation_translation(Quat::from_rotation_y(camera_yaw), Vec3::ZERO);
            let view = Some((Affine3A::IDENTITY, camera));
            let mut reference = before.clone();
            apply_twist_with_mount(&skeleton, &mut reference, gap, mounted);
            let expected = compose_with_view(&skeleton, &reference, view).unwrap();
            let mut authored = Vec::new();
            let result = sampler
                .compose_animated_with_locals(
                    &skeleton,
                    &mut animated,
                    gap,
                    mounted,
                    view,
                    |local| authored.push(local),
                )
                .unwrap();
            assert_eq!(authored[0] * authored[1], expected[1]);
            assert_eq!(result, expected);
            assert_eq!(animated, before);
            poses.push(result.to_vec());
        }
        assert_ne!(poses[1][0], poses[2][0]);
        assert_ne!(poses[2][2], poses[3][2]);
        assert_eq!(poses[0], poses[4]);
        animated[2].translation = Some((Vec3::NAN, 1.));
        let spine = animated[0].rotation;
        assert!(sampler
            .compose_animated(&skeleton, &mut animated, 1., false, None)
            .is_err());
        assert_eq!(animated[0].rotation, spine);
        assert_eq!(animated[1].rotation, None);
    }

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
            variation_next: None,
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
        let mut alias = animation.clone();
        alias.bones.clear();
        let mut sampler = PoseSampler::new(
            &skeleton,
            Arc::new(vec![Arc::new(animation.clone()), Arc::new(alias)]),
        );
        assert!(sampler
            .visit(999, 0., None, |_, _| unreachable!())
            .is_none());
        for time in [-0.5, 0., 0.25, 1., 3.] {
            let mut actual = vec![];
            sampler.reset(&mut actual);
            let mut visited = Vec::new();
            sampler
                .visit(0, time, None, |bone, value| {
                    actual[bone].accumulate(value, 1.);
                    visited.push(bone);
                })
                .unwrap();
            let mut expected = rest_locals(&skeleton);
            for (bone, local) in expected.iter_mut().enumerate() {
                // Dense first-record search from the original sampler.
                if let Some(track) = animation.bones.iter().find(|t| usize::from(t.bone) == bone) {
                    let sampled = sample_track(local.bind, track, time);
                    local.accumulate(&sampled, 1.);
                }
            }
            sampler
                .visit(0, time, Some(&[true, false, true]), |_, _| {
                    panic!("masked-out bone must not be sampled")
                })
                .unwrap();
            assert_eq!(visited, [1]);
            assert_eq!(actual, expected);
        }
        let models = compose(&skeleton, &sample_locals(&skeleton, &animation, 0.25)).unwrap();
        assert_eq!(models[0].w_axis.truncate(), Vec3::new(1., 0., 0.));
        assert_eq!(models[1].w_axis.truncate(), Vec3::new(3., 3., 0.));
        assert_eq!(models[2].w_axis.truncate(), Vec3::new(3., 5., 0.));
    }

    #[test]
    fn global_keys_match_the_materialized_seconds_at_period_boundaries() {
        let vector = GlobalSeqChannel {
            period_ms: 2000,
            keys: vec![
                (100, [0., 1., 2.]),
                (750, [1., 0., -1.]),
                (750, [2., -1., 1.]),
                (1625, [2., 3., 4.]),
            ],
        };
        let rotation = GlobalSeqChannel {
            period_ms: 2000,
            keys: vec![
                (100, Quat::IDENTITY.to_array()),
                (750, Quat::from_rotation_x(0.3).to_array()),
                (1625, Quat::from_rotation_y(0.8).to_array()),
            ],
        };
        let vec_keys: Vec<_> = vector
            .keys
            .iter()
            .map(|(t, v)| (*t as f32 / 1000., *v))
            .collect();
        let quat_keys: Vec<_> = rotation
            .keys
            .iter()
            .map(|(t, v)| (*t as f32 / 1000., *v))
            .collect();
        let globals = [GlobalSeqBone {
            bone: 0,
            translation: Some(vector),
            scale: None,
            rotation: Some(rotation),
        }];
        for time in [-0.5, 0., 0.1, 0.6, 0.75, 1.625, 1.99, 2., 123456789.123] {
            let mut locals = [Local {
                bind: Vec3::ZERO,
                translation: None,
                rotation: None,
                scale: None,
            }];
            apply_globals(&mut locals, &globals, time);
            let cursor = global_time(2000, time);
            assert_eq!(
                locals[0].translation,
                Some((vec_at(&vec_keys, cursor, |t| t), 1.))
            );
            assert_eq!(
                locals[0].rotation,
                Some((quat_at(&quat_keys, cursor, |t| t), 1.))
            );
        }
    }
}
