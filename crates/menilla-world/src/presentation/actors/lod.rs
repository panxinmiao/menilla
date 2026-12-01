//! Pinned631 creature_anim/lod.rs: park pose work, preserving animation clocks.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{ActorFacingFrame, ActorState};
use crate::{runtime::source_visibility::live_world, WorldView};
use anyhow::{Context, Result};
use menilla_assets::source_wmo_portal::{Frustum, SourceGroundQuery};
use myth::prelude::*;
#[derive(Clone, Copy)]
struct Switches {
    disabled: bool,
    park_all: bool,
    no_room: bool,
    no_mount_tilt: bool,
}
fn switches() -> Switches {
    static FLAGS: std::sync::OnceLock<Switches> = std::sync::OnceLock::new();
    *FLAGS.get_or_init(|| Switches {
        disabled: std::env::var_os("WOW_NO_ANIM_LOD").is_some(),
        park_all: std::env::var_os("WOW_ANIM_PARK_ALL").is_some(),
        no_room: std::env::var_os("WOW_NO_ROOM_LOD").is_some(),
        no_mount_tilt: std::env::var_os("WOW_NO_MOUNT_TILT").is_some(),
    })
}

#[derive(Default)]
pub(super) struct RigLod {
    pub(super) facts: Option<ActorFacingFrame>,
    out_since: Option<f64>,
    pub(super) parked: bool,
}
impl RigLod {
    fn update(&mut self, visible: bool, now: f64) -> bool {
        if visible {
            self.out_since = None;
            self.parked = false;
        } else if !self.parked {
            let since = *self.out_since.get_or_insert(now);
            if now - since >= 0.5 {
                self.out_since = None;
                self.parked = true;
            }
        }
        self.parked
    }
}
// Bevy Frustum::intersects_sphere(..., false), including the near plane and
// deliberately excluding the far plane, as the source animation gate does.
fn sphere_visible(frustum: &Frustum, center: Vec3, radius: f32) -> bool {
    frustum
        .half_spaces
        .iter()
        .take(5)
        .all(|plane| plane.normal_d().dot(center.extend(1.)) + radius >= 0.)
}

impl ActorState {
    /// Sample the unit's feet once. A seated rider inherits the mount's stance
    /// through its attachment; a mount without a seat leaves both rigs grounded.
    fn conform_to_ground(
        &mut self,
        scene: &mut Scene,
        ground: Option<&SourceGroundQuery>,
        origin: Vec3,
        dt: f32,
    ) -> Result<()> {
        let seated = self.mount.visual.as_ref().is_some_and(|mount| mount.seated);
        let body = self.root.zip(self.conform.as_mut()).filter(|_| !seated);
        let mount = self
            .mount
            .visual
            .as_mut()
            .and_then(|mount| mount.conform.as_mut().map(|conform| (mount.root, conform)));
        if body.is_none() && mount.is_none() {
            return Ok(());
        }
        let normal = if let Some(ground) = ground.filter(|_| !self.lod.parked) {
            let feet =
                live_world(scene, self.entity).context("terrain conform unit transform missing")?;
            let probe = Vec3::from(feet.translation) + origin + 2. * Vec3::Y;
            ground.cast_decal_hit(probe, 6.).map(|hit| hit.normal)
        } else {
            None
        };
        for (root, conform) in body.into_iter().chain(mount) {
            conform.sync(scene, root, normal, dt, self.lod.parked)?;
        }
        Ok(())
    }
}
impl WorldView {
    /// Same-frame room query/publication has settled; runs before the single
    /// Engine animation update. No native UI/frame or additional clock owner.
    pub(crate) fn update_client_actor_lod(&mut self, engine: &mut Engine, dt: f32) -> Result<()> {
        let scene = engine
            .scene_manager
            .get_scene_mut(self.scene_handle)
            .context("actor LOD scene removed")?;
        let Some(camera_world) = live_world(scene, self.camera.node) else {
            return Ok(());
        };
        let Some(camera) = scene.camera(self.camera.node) else {
            return Ok(());
        };
        let Some(vp) = camera.unjittered_view_projection_for_world(&camera_world) else {
            return Ok(());
        };
        let frustum = Frustum::from_clip_from_world(&vp);
        let flags = switches();
        let ground = (!flags.no_mount_tilt)
            .then(|| self.rooms.ground_query())
            .flatten();
        let rig_visible =
            |scene: &Scene, root, model: Option<&menilla_assets::DecodedModel>, embodied| {
                let world = live_world(scene, root)?;
                scene.animation_mixers.get(root)?;
                let scale = world.to_scale_rotation_translation().0.max_element();
                let radius = model
                    .and_then(|m| m.source_info.as_ref())
                    .and_then(|s| s.bounds)
                    .map_or(6., |b| b.ring_footprint * scale * 2. + 4.);
                Some(
                    flags.disabled
                        || embodied
                        || (!flags.park_all
                            && sphere_visible(&frustum, world.translation.into(), radius)
                            && (flags.no_room || self.rooms.actor_room_pvs_visible(root))),
                )
            };
        for actor in self.client_actors.actors.values_mut().chain(
            self.client_actors
                .retired
                .values_mut()
                .map(|r| &mut r.actor),
        ) {
            if let Some(facts) = actor.lod.facts {
                if let Some(mount) = &mut actor.mount.visual {
                    let visible = rig_visible(
                        scene,
                        mount.root,
                        Some(&mount.source.decoded),
                        facts.embodied,
                    );
                    if let (Some(pose), Some(visible)) = (&mount.pose, visible) {
                        let parked = mount.lod.update(visible, self.seconds);
                        self.rooms.set_actor_pose_admitted(mount.root, !parked);
                        // A synthetic mount has no creature-template ObjectStore.
                        pose.set_source_lod(parked, false);
                    }
                }
                if let Some((root, visible)) = actor.root.and_then(|root| {
                    rig_visible(scene, root, actor.decoded.as_deref(), facts.embodied)
                        .map(|visible| (root, visible))
                }) {
                    let parked = actor.lod.update(visible, self.seconds);
                    self.rooms.set_actor_pose_admitted(root, !parked);
                    let evaluate_imported_pose = match &actor.pose {
                        Some(pose) => {
                            pose.set_source_lod(parked, facts.more_audible);
                            // Its imported mixer remains clock-only even while awake.
                            false
                        }
                        // Driverless GameObject rigs use the actual imported sampler.
                        None => !parked,
                    };
                    scene
                        .animation_mixers
                        .get_mut(root)
                        .unwrap()
                        .set_pose_evaluation_enabled(evaluate_imported_pose);
                }
            }
            if !flags.no_mount_tilt {
                actor.conform_to_ground(scene, ground.as_deref(), self.origin, dt)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_half_second_park_wakes_immediately_and_does_not_debounce_each_frame() {
        let mut lod = RigLod::default();
        assert!(!lod.update(false, 10.));
        assert!(!lod.update(false, 10.499));
        assert!(lod.update(false, 10.5));
        assert!(lod.update(false, 11.));
        assert!(!lod.update(true, 11.));
        assert!(!lod.update(false, 11.1));
        assert!(!lod.update(false, 11.59));
        assert!(lod.update(false, 11.6));
    }
    #[test]
    fn padded_source_sphere_has_no_distance_cut_and_excludes_only_real_frustum_planes() {
        let vp = Mat4::perspective_infinite_reverse_rh(45f32.to_radians(), 1., 0.1);
        let f = Frustum::from_clip_from_world(&vp);
        assert!(sphere_visible(&f, Vec3::new(0., 0., -100_000.), 6.));
        assert!(!sphere_visible(&f, Vec3::new(0., 0., 20.), 6.));
        assert!(sphere_visible(&f, Vec3::new(0., 0., 0.), 6.));
    }
}
