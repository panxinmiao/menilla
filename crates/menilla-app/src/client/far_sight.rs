//! Pinned player/view_subject.rs and 0x5ee290. The wire latch and camera
//! subject intentionally have separate lifetimes when the remote object is lost.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{host::SharedState, NativeSession};
use benilla_protocol::SessionEvent;
use crossbeam_channel::Sender;
use menilla_session::{
    world::{motion::ObjectPose, ObjectNotice, ObjectWorld},
    ClientCommand,
};
use std::cell::Cell;

#[derive(Clone, Copy, Default)]
struct State {
    on: bool,
    camera: Option<u64>,
}

#[derive(Default)]
pub(super) struct FarSight(Cell<State>);

pub(super) struct FarSightNotice {
    pub(super) focus_changed: bool,
    pub(super) follow_ended: bool,
}

impl FarSight {
    pub(super) fn on(&self) -> bool {
        self.0.get().on
    }

    fn camera(&self) -> Option<u64> {
        self.0.get().camera
    }

    pub(super) fn free(&self) {
        self.0.set(State::default());
    }

    pub(super) fn update(
        &self,
        field: Option<u64>,
        objects: &ObjectWorld,
        commands: &Sender<ClientCommand>,
    ) -> bool {
        let mut state = self.0.get();
        let held = field.filter(|&guid| objects.object(guid).is_some());
        if field.is_some() && held.is_none() {
            state.camera = None;
            self.0.set(state);
            return false;
        }
        let camera = held.filter(|&guid| state.camera != Some(guid));
        let on = camera.is_some();
        if on != state.on {
            let _ = commands.send(ClientCommand::FarSight { engage: on });
        }
        self.0.set(State { on, camera });
        true
    }
}

impl SharedState {
    /// Both map arrows read the camera's followed object (0x4eb07e / 0x4a7c7c).
    /// A missing followed object leaves the previous arrow facing in place.
    pub(super) fn map_object_facing(&self) -> Option<f32> {
        let guid = if let Some(guid) = self.far_sight.camera() {
            let fields = &self.objects.object(guid)?.fields;
            let mask = fields.object_type_mask().unwrap_or_default();
            if mask & 0x40 != 0 {
                return Some(
                    fields
                        .dynamicobject_position()
                        .map_or(0., |(_, facing)| facing),
                );
            }
            if mask & 0x20 != 0 {
                return Some(
                    fields
                        .gameobject_position()
                        .map_or(0., |(_, facing)| facing),
                );
            }
            guid
        } else {
            let player = self.objects.active_player()?;
            self.objects.mover().unwrap_or(player)
        };
        Some(
            self.objects
                .object(guid)?
                .pose()?
                .orientation
                .rem_euclid(std::f32::consts::TAU),
        )
    }

    fn far_sight_field(&self) -> Option<u64> {
        self.objects
            .active_player()
            .and_then(|guid| self.objects.object(guid))?
            .fields
            .player_farsight()
    }

    pub(super) fn far_sight_event(&self, event: &SessionEvent) -> bool {
        if !matches!(event, SessionEvent::FarSightCleared) {
            return false;
        }
        if self.far_sight.on() && self.objects.active_player().is_some() {
            self.far_sight
                .update(self.far_sight_field(), &self.objects, &self.commands);
        }
        true
    }

    pub(super) fn far_sight_notice(&self, notice: &ObjectNotice) -> Option<(u16, FarSightNotice)> {
        match notice {
            ObjectNotice::Field {
                guid,
                index,
                notify,
                ..
            }
            | ObjectNotice::FieldVisit {
                guid,
                index,
                notify,
                ..
            } if self.objects.active_player() == Some(*guid)
                && (712..714).contains(index)
                && notify.first_changed_visit(712..714) == Some(*index) =>
            {
                Some((*index, FarSightNotice {
                    focus_changed: true,
                    follow_ended: self.far_sight_field_edge(),
                }))
            }
            ObjectNotice::CreateHook(guid) | ObjectNotice::ReactivatedEnd(guid)
                if self.far_sight_field() == Some(*guid) && !self.far_sight.on() =>
            {
                self.start_far_sight(*guid).then_some((0, FarSightNotice {
                    focus_changed: false,
                    follow_ended: true,
                }))
            }
            ObjectNotice::Released(guid) | ObjectNotice::Destroyed(guid)
                if self.objects.self_guid() == Some(*guid) =>
            {
                self.far_sight.free();
                None
            }
            _ => None,
        }
    }

    /// Start's teardown is at the field/arrival edge, ahead of its UI signal.
    /// An already-controlled camera subject keeps its own movement.
    fn start_far_sight(&self, guid: u64) -> bool {
        self.far_sight.update(Some(guid), &self.objects, &self.commands);
        self.objects.mover().is_some_and(|mover| {
            mover != guid && self.objects.active_player() == Some(mover)
                && self.controller.borrow_mut().cancel_auto_move()
        })
    }

    pub(super) fn far_sight_field_edge(&self) -> bool {
        let field = self.far_sight_field();
        // The field watcher reaches Start for a held subject and End otherwise.
        if let Some(guid) = field.filter(|&guid| self.objects.object(guid).is_some()) {
            if !self.far_sight.on() {
                return self.start_far_sight(guid);
            }
        } else if self.far_sight.on() {
            self.far_sight.update(field, &self.objects, &self.commands);
        }
        false
    }

    pub(super) fn far_sight_validate_camera(&self) {
        if self.far_sight.on()
            && self
                .far_sight
                .camera()
                .is_some_and(|guid| self.objects.object(guid).is_none())
        {
            self.far_sight
                .update(self.far_sight_field(), &self.objects, &self.commands);
        }
    }

    pub(super) fn camera_subject(&self) -> Option<(u64, bool)> {
        self.far_sight
            .camera()
            .filter(|&guid| self.objects.object(guid).and_then(|r| r.pose()).is_some())
            .map(|guid| (guid, true))
            .or_else(|| {
                self.objects
                    .mover()
                    .or(self.objects.active_player())
                    .map(|guid| (guid, false))
            })
    }
}

impl NativeSession {
    pub(crate) fn camera_subject(&self) -> Option<(u64, bool)> {
        self.shared.borrow().camera_subject()
    }

    pub(crate) fn camera_focus_pose(&self) -> Option<ObjectPose> {
        let shared = self.shared.borrow();
        shared.objects.object(shared.camera_subject()?.0)?.pose()
    }
}

#[cfg(test)]
mod tests;
