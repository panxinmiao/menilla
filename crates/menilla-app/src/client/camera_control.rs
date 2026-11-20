//! Native Lua camera verbs over the same rig the world presents.
//! The saved view rows and their clock match benilla 63167449.
use super::{cvars::Cvars, ClientHost, NativeSession};
use benilla_ui::script::{BindingInput, CameraViewRequest, FiredInput, ScriptCall, UiScript};
use menilla_world::runtime::camera::CameraRig;
use std::{cell::RefCell, rc::Rc};

pub(super) fn new_camera(cvars: &Cvars) -> Rc<RefCell<CameraRig>> {
    Rc::new(RefCell::new(login_camera(cvars)))
}

fn login_camera(cvars: &Cvars) -> CameraRig {
    let mut rig = CameraRig::default();
    // setup_player's camera, before the first real mover seats LOGIN_PITCH.
    rig.set_orbit_degrees(0., 0.5_f32.to_degrees(), 15.);
    rig.seed_saved_views(&|name| cvars.get(name).map(str::to_owned));
    rig
}

impl NativeSession {
    pub(crate) fn camera_rig(&self) -> Rc<RefCell<CameraRig>> {
        self.shared.borrow().camera.clone()
    }

    /// A completed world leave destroys transient camera state. Existing
    /// hosts keep the same handle and the next world sees the archived slots.
    pub(crate) fn reset_camera_rig(&self) -> Rc<RefCell<CameraRig>> {
        let shared = self.shared.borrow();
        *shared.camera.borrow_mut() = login_camera(&shared.cvars);
        shared.camera.clone()
    }

    pub(crate) fn park_camera_controls(&self, parked: bool) {
        self.shared.borrow_mut().camera_parked = parked;
    }

    pub(super) fn rebuild_camera_view_state(&self, facing: f32) {
        let shared = self.shared.borrow();
        let mut camera = shared.camera.borrow_mut();
        camera.rebuild_ui_camera(facing);
        camera.seed_saved_views(&|name| shared.cvars.get(name).map(str::to_owned));
    }
}

impl ClientHost {
    pub(super) fn camera_view_call(&self, script: &mut UiScript, call: &ScriptCall) -> bool {
        let ScriptCall::CameraView(request) = call else {
            return false;
        };
        let mut shared = self.shared.borrow_mut();
        if shared.camera_parked {
            return true;
        }
        let facing = shared
            .objects
            .mover()
            .or(shared.objects.active_player())
            .and_then(|guid| shared.objects.object(guid))
            .and_then(|body| body.pose())
            .map_or(0., |pose| pose.orientation);
        let writes = {
            let mut rig = shared.camera.borrow_mut();
            rig.sync_cvars(&|name| shared.cvars.get(name).map(str::to_owned));
            rig.sync_saved_view_cvars(&|name| shared.cvars.get(name).map(str::to_owned));
            match request {
                CameraViewRequest::Set(slot) => {
                    rig.select_saved_view(*slot, facing).into_iter().collect()
                }
                CameraViewRequest::Save(slot) => rig.save_view(*slot, facing),
                CameraViewRequest::Reset(slot) => rig.reset_saved_view(*slot, facing),
                CameraViewRequest::Next => rig.step_saved_view(true, facing).into_iter().collect(),
                CameraViewRequest::Prev => rig.step_saved_view(false, facing).into_iter().collect(),
                CameraViewRequest::FlipYaw(degrees) => {
                    rig.flip_camera_yaw(*degrees);
                    Vec::new()
                }
            }
        };
        for (name, value) in writes {
            shared.cvars.set(name, &value);
        }
        // The same live registry callbacks and mirror used by SetCVar. A
        // subsequent Lua GetCVar observes the completed camera call.
        shared.sync_cvars(script);
        true
    }

    pub(super) fn camera_binding(&self, input: BindingInput) -> bool {
        if !matches!(
            input,
            BindingInput::ViewStart(_)
                | BindingInput::ViewStop(_)
                | BindingInput::Fire(FiredInput::CameraZoomIn(_) | FiredInput::CameraZoomOut(_))
        ) {
            return false;
        }
        let shared = self.shared.borrow();
        let mut rig = shared.camera.borrow_mut();
        match input {
            BindingInput::ViewStart(axis) => rig.keyboard_camera_axis(axis as usize, true),
            BindingInput::ViewStop(axis) => rig.keyboard_camera_axis(axis as usize, false),
            BindingInput::Fire(
                FiredInput::CameraZoomIn(yards) | FiredInput::CameraZoomOut(yards),
            ) => {
                let speed = shared
                    .cvars
                    .get("cameraDistanceMoveSpeed")
                    .and_then(|s| s.parse::<f32>().ok())
                    .unwrap_or(8.33);
                rig.keyboard_camera_zoom(
                    matches!(input, BindingInput::Fire(FiredInput::CameraZoomOut(_))),
                    yards,
                    speed,
                );
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::casting_integration_tests::{lua, setup};
    use menilla_world::runtime::camera::{CameraCollision, CameraSubject};
    use myth::math::Vec3;

    struct OpenSpace;
    impl CameraCollision for OpenSpace {
        fn cast_camera(&self, _: Vec3, _: Vec3, _: bool) -> Option<f32> {
            None
        }
        fn ray_body(&self, _: Vec3, _: Vec3, _: f32) -> Option<f32> {
            None
        }
    }

    #[test]
    #[ignore = "requires installed MPQs (MYTH_WOW_DATA); stock Lua with the shared native camera rig"]
    fn installed_saved_camera_views_and_axis_calls_reach_the_live_rig() {
        let (mut session, _, _) = setup();
        let camera = session.camera_rig();
        lua::<()>(
            &mut session,
            r#"
            SetView(4)
            SaveView(3)
            assert(tonumber(GetCVar('cameraView')) == 3)
            assert(math.abs(tonumber(GetCVar('cameraDistanceB')) - 13.88) < .001)
            assert(math.abs(tonumber(GetCVar('cameraPitchB')) - 30) < .001)
            SetCVar('cameraViewBlendStyle', '2')
            PrevView(); assert(tonumber(GetCVar('cameraView')) == 2)
            NextView(); assert(tonumber(GetCVar('cameraView')) == 3)
            SetView(5); NextView(); assert(tonumber(GetCVar('cameraView')) == 4)
            SetView(1); PrevView(); assert(tonumber(GetCVar('cameraView')) == 0)
            ResetView(3)
            assert(tonumber(GetCVar('cameraDistanceB')) == 5.55)
            SetView(2)
            "#,
        );
        let subject = CameraSubject {
            feet: Vec3::ZERO,
            pivot_height: Some(2.),
            movement: Default::default(),
            nearclip: 0.1,
            surface_y: None,
        };
        let before = camera.borrow().facing_yaw();
        lua::<()>(&mut session, "MoveViewRightStart()");
        {
            let mut rig = camera.borrow_mut();
            rig.update_subject(subject, 0.1, &OpenSpace);
            assert_eq!(rig.facing_yaw(), before);
            rig.update_subject(subject, 0.1, &OpenSpace);
            assert!((rig.facing_yaw() - before - 18_f32.to_radians()).abs() < 1e-5);
        }
        lua::<()>(&mut session, "MoveViewRightStop(); FlipCameraYaw(180)");
        let mut rig = camera.borrow_mut();
        let pose = rig.update_subject(subject, 0.1, &OpenSpace);
        let at = rig.facing_yaw();
        assert!((at - before - 36_f32.to_radians()).abs() < 1e-5);
        let expected = myth::math::Quat::from_rotation_y(at + std::f32::consts::PI) * Vec3::NEG_Z;
        let aim = pose.target - pose.eye;
        assert!(aim.dot(expected) > 0.9);
        rig.update_subject(subject, 0.1, &OpenSpace);
        assert_eq!(rig.facing_yaw(), at);
    }
}
