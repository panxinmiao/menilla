//! Source camera controller over the canonical followed body and resident geometry.
use crate::client::{BodyMotionWorld, NativeSession};
use anyhow::Result;
use menilla_world::{
    runtime::camera::{
        collision::CollisionWorld, CameraFollowInput, CameraRig, CameraSubject, SubjectState,
    },
    WorldView,
};
use myth::prelude::*;
#[cfg(any(feature = "test-support", feature = "rdg-profile"))]
use std::time::{Duration, Instant};
use std::{
    cell::{Ref, RefCell, RefMut},
    rc::Rc,
};

pub(super) struct FollowCamera {
    rig: Rc<RefCell<CameraRig>>,
    collision: Option<(u64, CollisionWorld)>,
    followed: Option<(u64, u64, bool)>,
    pending_cut: bool,
    look_epoch: u64,
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    frame_timings: [Duration; 3],
}
impl FollowCamera {
    pub(super) fn new(rig: Rc<RefCell<CameraRig>>) -> Self {
        Self {
            rig,
            collision: None,
            followed: None,
            pending_cut: false,
            look_epoch: 0,
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            frame_timings: [Duration::ZERO; 3],
        }
    }
    pub(super) fn rig(&self) -> Ref<'_, CameraRig> {
        self.rig.borrow()
    }
    pub(super) fn rig_mut(&self) -> RefMut<'_, CameraRig> {
        self.rig.borrow_mut()
    }
    /// Current camera update only; these children are nested in camera_update.
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub(super) fn take_frame_timings(&mut self) -> [(&'static str, Duration); 3] {
        let [query, replace, rig] = std::mem::take(&mut self.frame_timings);
        [
            ("camera_collision_query_new", query),
            ("camera_collision_owner_replace", replace),
            ("camera_rig_query", rig),
        ]
    }
    pub fn sync_look(&mut self, control: &crate::client::control::SelfController) {
        let (epoch, sticky) = control.look_camera_state();
        if self.look_epoch != epoch {
            self.rig.borrow_mut().apply_source_look_edge(sticky);
            self.look_epoch = epoch;
        }
    }
    pub fn world_loaded(&mut self) -> Option<CollisionWorld> {
        // Different worlds may reuse the same numeric geometry revision.
        // The wire handler already seats yaw; pitch and zoom remain live.
        self.pending_cut = true;
        self.collision.take().map(|(_, query)| query)
    }
    pub(super) fn invalidate_follow_history(&mut self) {
        self.followed = None;
        self.pending_cut = true;
    }
    pub fn seat_source_angles(&mut self, facing: f32, pitch: Option<f32>) {
        self.rig.borrow_mut().seat_source_angles(facing, pitch);
        self.pending_cut = true;
    }
    /// UI_Init replaces only the camera, retaining the actual world/body and
    /// collision snapshot. `facing` is the canonical local player's wire aim.
    pub fn reload_ui(&mut self) {
        self.pending_cut = true;
        // The new camera's look session is empty, as is the controller's
        // release_ui_primaries session. Keep the same followed body: forcing a
        // subject change would seed a different first-frame follow descriptor.
        self.look_epoch = 0;
    }
    pub fn update(
        &mut self,
        engine: &mut Engine,
        world: &mut WorldView,
        session: &NativeSession,
        motion: &BodyMotionWorld,
        dt: f32,
        enabled: bool,
    ) -> Result<()> {
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.frame_timings = [Duration::ZERO; 3];
        }
        let objects = session.objects();
        let Some((guid, remote)) = session.camera_subject() else {
            return Ok(());
        };
        let Some(record) = objects.object(guid) else {
            return Ok(());
        };
        let Some(pose) = record.pose() else {
            return Ok(());
        };
        let followed = (guid, record.allocation, remote);
        if self.followed != Some(followed) {
            self.rig.borrow_mut().reset_source_follow();
            self.followed = Some(followed);
            self.pending_cut = true;
        }
        let revision = world.client_collision_revision();
        if self
            .collision
            .as_ref()
            .is_none_or(|(old, _)| *old != revision)
            && world.client_ground_query().is_some()
        {
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let query_started = Instant::now();
            let collision = world.client_camera_collision(engine)?;
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                self.frame_timings[0] = query_started.elapsed();
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            let replace_started = Instant::now();
            // The new query is evaluated before this assignment, as before.
            // Include the previous owner's handoff or synchronous fallback.
            if let Some((_, previous)) = self.collision.replace((revision, collision)) {
                world.retire_camera_query_data(previous);
            }
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            {
                self.frame_timings[1] = replace_started.elapsed();
            }
        }
        // A live residency demand retains the last accepted query while the
        // new rooms and walking publication are still settling.
        if self.collision.is_none() {
            return Ok(());
        }
        let controller = session.controller();
        let controller = controller.borrow();
        let command = if remote { 0 } else { controller.command_word() };
        self.sync_look(&controller);
        let mut rig = self.rig.borrow_mut();
        rig.sync_cvars(&|key| session.cvar(key));
        let moving = record.animation_motion();
        let origin = menilla_assets::wow_to_myth(world.origin_wow());
        let feet = menilla_assets::wow_to_myth(pose.position) - origin;
        let near = rig.projection_near().unwrap_or(0.1).clamp(0.01, 0.33);
        rig.set_follow_input(CameraFollowInput {
            facing: pose.orientation,
            enabled,
            command,
            look_held: controller.is_looking(),
        });
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        let rig_started = Instant::now();
        // Include the real pivot/water queries used to construct this subject.
        let subject = CameraSubject {
            feet,
            pivot_height: world
                .client_camera_pivot(guid, !remote && moving.flags & 0x0020_0000 != 0)
                .or(remote.then_some(1.8)),
            movement: SubjectState {
                move_flags: if remote { 0 } else { moving.flags },
                taxi: !remote && record.fields.unit_flags() & 0x100000 != 0,
                mounted: !remote && record.fields.unit_mount_display_id() != 0,
                facing: pose.orientation,
                speed: if remote { 0. } else { moving.speed },
                command,
                track: command & 0x100000 != 0,
                fear: command & 0x20000000 != 0,
                ..Default::default()
            },
            nearclip: near,
            surface_y: if remote {
                None
            } else {
                motion.camera_surface(guid, record)
            },
        };
        let collision = &self.collision.as_ref().unwrap().1;
        let camera_pose = if remote {
            rig.update_remote_subject(subject, dt, collision)
        } else {
            rig.update_subject(subject, dt, collision)
        };
        let fov_scale = rig.scope_fov_scale();
        drop(rig);
        #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
        {
            self.frame_timings[2] = rig_started.elapsed();
        }
        world.set_client_camera(
            engine,
            menilla_assets::myth_to_wow(camera_pose.eye + origin),
            camera_pose.rotation,
        )?;
        // benilla-world/view.rs uses a diagonal FOV for the followed camera.
        let (w, h) = engine.size();
        // A minimized window has no output extent. Keep the last valid lens
        // while movement, streaming and network state continue updating.
        if w == 0 || h == 0 {
            return Ok(());
        }
        let aspect = w as f32 / h as f32;
        world.set_client_scoped_camera_lens(engine, aspect, near, self.pending_cut, fov_scale)?;
        self.pending_cut = false;
        Ok(())
    }
}
