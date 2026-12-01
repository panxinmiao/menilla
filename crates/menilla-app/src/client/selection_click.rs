//! Source arm/release and ordinary left selection at the input-call boundary.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    host::SharedState,
    selection::{self, host::Signalled, ObjectRef},
    ClientHost, HostAction,
};
use benilla_ui::script::{ClickCall, ClickMode, PlateAction, PlateClick, ScriptCall, UiScript};

/// Source split press slots, not a newly sampled release hover. World arm traces
/// no UI/nameplate; a nameplate invokes its own PlateClick directly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ClickPick {
    pub(crate) attack_fork: bool,
    pub(crate) unit: Option<ObjectRef>,
    // The pressed Entity can outlive its GUID index while its old model fades.
    pub(crate) unit_entity: Option<myth::prelude::NodeHandle>,
    pub(crate) unit_distance: f32,
    pub(crate) corpse: Option<ObjectRef>,
    pub(crate) refused: bool,
    pub(crate) object: Option<u64>,
    pub(crate) object_ref: Option<ObjectRef>,
    pub(crate) object_cursor: Option<super::gameobjects::GoCursor>,
    pub(crate) object_distance: f32,
    pub(crate) world_distance: f32,
    pub(crate) world_point: Option<[f32; 3]>,
    pub(crate) ray: Option<[f32; 3]>,
}
impl ClickPick {
    pub(super) fn seat_unit(&mut self, state: &SharedState, guid: u64) {
        self.unit = state
            .objects
            .object(guid)
            .map(|record| ObjectRef::of(guid, record));
        self.unit_entity = state
            .combat_presentation
            .owner(&state.objects, guid)
            .and_then(|owner| owner.entity);
    }
}
impl Default for ClickPick {
    fn default() -> Self {
        Self {
            attack_fork: false,
            unit: None,
            unit_entity: None,
            unit_distance: f32::INFINITY,
            corpse: None,
            refused: false,
            object: None,
            object_ref: None,
            object_cursor: None,
            object_distance: f32::INFINITY,
            world_distance: f32::INFINITY,
            world_point: None,
            ray: None,
        }
    }
}
/// Provided from the actual source frame clock and requested camera motion.
/// Missing motion ownership is unknown, not a fabricated zero rotation.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ClickContext {
    pub(crate) now: f32,
    pub(crate) covering: bool,
    pub(crate) inspect: bool,
    pub(crate) frame_travel: Option<[f32; 2]>,
}
#[derive(Clone, Copy, Debug)]
struct PressGesture {
    at: f32,
    yaw: f32,
    pitch: f32,
    travel_known: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Release {
    Click,
    Drag,
    TravelUnbound,
}
impl PressGesture {
    fn new(now: f32, travel_known: bool) -> Self {
        Self {
            at: now,
            yaw: 0.,
            pitch: 0.,
            travel_known,
        }
    }
    fn add_travel(&mut self, yaw: f32, pitch: f32) {
        self.yaw += yaw;
        self.pitch += pitch;
    }
    fn release(mut self, context: ClickContext) -> Release {
        let elapsed = context.now - self.at;
        if elapsed < 0.200 {
            return Release::Click;
        }
        if elapsed < 0.800 {
            let Some([yaw, pitch]) = context.frame_travel.filter(|_| self.travel_known) else {
                return Release::TravelUnbound;
            };
            self.add_travel(yaw, pitch);
            return if self.yaw < 2.25 * std::f32::consts::PI / 180.
                && self.pitch < 2.0 * std::f32::consts::PI / 180.
            {
                Release::Click
            } else {
                Release::Drag
            };
        }
        Release::Drag
    }
}
#[derive(Default)]
pub(crate) struct ClickState {
    pub(crate) context: ClickContext,
    armed: Option<(ClickMode, PressGesture)>,
    press: ClickPick,
    untraced: bool,
    at: Option<[f32; 2]>,
}
impl ClickState {
    pub(crate) fn set_context(&mut self, context: ClickContext) {
        self.context = context;
    }
    /// Prior frames' look session travel, in positive requested radians. The
    /// release frame is provided separately in context before pitch clamping.
    pub(crate) fn add_travel(&mut self, [yaw, pitch]: [f32; 2]) {
        if let Some((_, gesture)) = &mut self.armed {
            gesture.add_travel(yaw, pitch);
        }
    }
    pub(crate) fn disarm(&mut self) {
        self.armed = None;
        self.untraced = false;
    }
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
    fn arm(&mut self, mode: ClickMode, at: Option<[f32; 2]>, pick: Option<ClickPick>) {
        self.armed = Some((
            mode,
            PressGesture::new(self.context.now, self.context.frame_travel.is_some()),
        ));
        self.at = at;
        if let Some(pick) = pick {
            self.press = pick;
            self.untraced = false;
        } else {
            self.untraced = true;
        }
    }
    fn release(&mut self) -> Option<Result<(ClickMode, ClickPick), Release>> {
        let (mode, gesture) = self.armed.take()?;
        if self.context.covering {
            return None;
        }
        Some(match gesture.release(self.context) {
            Release::Click => Ok((mode, self.press)),
            other => Err(other),
        })
    }
}
/// A real missing owner/leg. Recording a debt never claims its operation ran.
#[derive(Clone, Debug, PartialEq)]
pub enum ClickBoundary {
    PickerUnavailable,
    DeferredLimit,
    CameraTravelUnbound,
    PayloadSelect {
        guid: Option<u64>,
    },
    SpellCursor {
        guid: Option<u64>,
        world_point: Option<[f32; 3]>,
    },
    RightAction {
        unit: Option<u64>,
        corpse: Option<u64>,
        object: Option<u64>,
        world_point: Option<[f32; 3]>,
    },
}
pub(super) type PickProvider<'a> =
    dyn FnMut(&SharedState, Option<[f32; 2]>) -> Option<ClickPick> + 'a;
impl ClientHost {
    pub(super) fn greet_selection(&mut self, pick: ClickPick, object: ObjectRef) {
        let owner = menilla_world::effects::client::Owner {
            guid: object.guid,
            allocation: object.allocation,
        };
        let owner = pick
            .unit_entity
            .map_or(owner.unbound(), |entity| owner.at_entity(entity));
        self.shared
            .borrow_mut()
            .actions
            .push(HostAction::SelectGreeting(owner));
    }
    pub(super) fn discard_world_arm(&mut self, script: &mut UiScript) {
        self.shared.borrow_mut().click.disarm();
        script.take_click_calls();
    }
    /// A missing resident query is not an empty press. Cancel only this new
    /// world arm; its surrounding mouse/look binding continues immediately.
    pub(super) fn cancel_unavailable_world_arm(&mut self, script: &mut UiScript) {
        self.discard_world_arm(script);
        self.click_boundary(ClickBoundary::PickerUnavailable);
    }
    pub(super) fn cancel_untraced_world_arm(&mut self, script: &mut UiScript) {
        let untraced = self.shared.borrow().click.untraced;
        if untraced {
            self.discard_world_arm(script);
        }
    }
    fn click_boundary(&mut self, boundary: ClickBoundary) {
        self.shared
            .borrow_mut()
            .actions
            .push(HostAction::ClickBoundary(boundary));
    }
    /// Apply under the scoped input CallHost. Without its tracer an arm is
    /// marked untraced, as source ArmLeg does; no empty-world pick is invented.
    pub(super) fn click_call(
        &mut self,
        script: &mut UiScript,
        call: &ScriptCall,
        mut picker: Option<&mut PickProvider<'_>>,
    ) -> bool {
        let step = match *call {
            ScriptCall::WorldClick(step) => step,
            ScriptCall::PlateClick(click) => {
                self.plate_left(script, click);
                return true;
            }
            _ => return false,
        };
        let waits = {
            let shared = self.shared.borrow();
            script.has_click_calls() || (shared.click.untraced && step == ClickCall::Release)
        };
        if waits {
            script.defer_click(step);
            return true;
        }
        match step {
            ClickCall::Disarm => self.shared.borrow_mut().click.disarm(),
            ClickCall::Arm(mode) => {
                let at = script.click_press().at;
                let pick = picker
                    .as_mut()
                    .and_then(|picker| picker(&self.shared.borrow(), at));
                let mut shared = self.shared.borrow_mut();
                let context = shared.click.context;
                let refused =
                    mode == ClickMode::Select && (script.click_press().eaten || context.inspect);
                if context.covering || refused {
                    shared.click.disarm();
                } else {
                    shared.click.arm(mode, at, pick);
                }
            }
            ClickCall::Release => {
                let release = self.shared.borrow_mut().click.release();
                match release {
                    Some(Ok((ClickMode::Select, pick))) => {
                        self.left_pick(script, pick, false, true)
                    }
                    Some(Ok((ClickMode::Action, pick))) => {
                        self.right_pick(script, pick, false, true)
                    }
                    Some(Err(Release::TravelUnbound)) => {
                        self.click_boundary(ClickBoundary::CameraTravelUnbound)
                    }
                    _ => {}
                }
            }
        }
        true
    }
    /// Source arm::settle: complete an untraced arm and then its deferred calls
    /// before the record returns. New nested arms may leave another pass owing.
    pub(super) fn finish_click_record(
        &mut self,
        script: &mut UiScript,
        picker: &mut PickProvider<'_>,
    ) {
        for _ in 0..16 {
            let pending = {
                let shared = self.shared.borrow();
                shared.click.untraced.then_some(shared.click.at)
            };
            if let Some(at) = pending {
                let pick = picker(&self.shared.borrow(), at);
                let Some(pick) = pick else {
                    self.click_boundary(ClickBoundary::PickerUnavailable);
                    return;
                };
                let mut shared = self.shared.borrow_mut();
                shared.click.press = pick;
                shared.click.untraced = false;
            }
            let steps = script.take_click_calls();
            if steps.is_empty() {
                return;
            }
            for step in steps {
                // This direct engine turn has the same holding state as an
                // applied click; nested listeners borrow the real inner host.
                script.host_out(|script| {
                    self.click_call(script, &ScriptCall::WorldClick(step), Some(&mut *picker));
                });
            }
        }
        if self.shared.borrow().click.untraced || script.has_click_calls() {
            self.click_boundary(ClickBoundary::DeferredLimit);
        }
    }
    fn plate_left(&mut self, script: &mut UiScript, click: PlateClick) {
        let mut pick = ClickPick::default();
        {
            let shared = self.shared.borrow();
            if shared.objects.active_player().is_none()
                || !shared.objects.object(click.guid).is_some_and(|o| o.is_unit())
            {
                return;
            }
            pick.seat_unit(&shared, click.guid);
        }
        if click.action == PlateAction::Interact {
            pick.attack_fork =
                super::loot::attack_fork(&self.shared.borrow(), &self.catalogs, click.guid);
            self.right_pick(script, pick, true, click.may_cast);
            return;
        }
        // Plate selection uses SelectFront, unlike the world router's leg.
        pick.unit_distance = 0.;
        self.left_pick(script, pick, true, click.may_cast);
    }
    fn left_pick(&mut self, script: &mut UiScript, pick: ClickPick, plate: bool, may_cast: bool) {
        let (charmed, deselect) = {
            let shared = self.shared.borrow();
            let own = shared
                .objects
                .active_player()
                .and_then(|guid| shared.objects.object(guid));
            (
                own.is_some_and(|object| object.fields.unit_charmed_by().is_some()),
                shared
                    .cvars
                    .get("deselectOnClick")
                    .map_or(true, |value| benilla_ui::script::record_float(value) != 0.),
            )
        };
        if !plate && charmed {
            return;
        }
        if let Some(unit) = pick.unit.filter(|u| {
            self.shared
                .borrow()
                .objects
                .object(u.guid)
                .is_some_and(|o| o.allocation == u.allocation)
        }) {
            self.trade_world_click(script, unit.guid);
            self.feed_pet_here(script, unit.guid, may_cast);
        }
        // Item and money drops run before the ordinary select, even when the
        // trade leaves the payload held. Cast listeners can change targeting.
        let targeting = self.shared.borrow().spell_state.targeting.active();
        if !plate
            && pick.unit.is_some()
            && script.cursor_payload().is_some_and(|p| {
                !matches!(
                    p,
                    benilla_ui::script::CursorPayload::Item(_)
                        | benilla_ui::script::CursorPayload::Money(_)
                )
            })
        {
            self.click_boundary(ClickBoundary::PayloadSelect {
                guid: pick.unit.map(|unit| unit.guid),
            });
            return;
        }
        if targeting && !plate {
            let go_nearer = pick.object.is_some()
                && (pick.unit.is_none() && pick.corpse.is_none()
                    || pick.object_distance < pick.unit_distance);
            let wants_go = self
                .shared
                .borrow()
                .spell_state
                .targeting
                .pending()
                .is_some_and(|(_, _, word)| word & 0x4800 != 0);
            if go_nearer && wants_go {
                if let Some(object) = pick.object_ref.filter(|object| {
                    self.shared
                        .borrow()
                        .objects
                        .object(object.guid)
                        .is_some_and(|r| r.allocation == object.allocation)
                }) {
                    self.bind_gameobject_cursor_here(script, object.guid, may_cast);
                }
                return;
            }
            if let Some(object) = pick.unit {
                self.greet_selection(pick, object);
                let valid = self
                    .shared
                    .borrow()
                    .objects
                    .object(object.guid)
                    .is_some_and(|record| record.allocation == object.allocation);
                if valid {
                    let mark = super::group::stamp().wrapping_add(1);
                    let stage = self
                        .with_cursor_context(may_cast, |state, ctx, commands| {
                            state.bind_cursor(
                                object.guid,
                                may_cast,
                                ctx,
                                commands,
                                std::time::Instant::now(),
                            )
                        })
                        .flatten();
                    if let Some(stage) = stage {
                        self.shared
                            .borrow_mut()
                            .spell_stages
                            .push_back((mark, stage));
                    }
                    self.finish_casts(script);
                    self.commit_cast_views(script);
                }
                return;
            }
            if let Some(corpse) = pick.corpse {
                self.bind_corpse_cursor_here(script, corpse, may_cast);
                return;
            }
            if pick.refused {
                return;
            }
            if let Some(point) = pick.world_point {
                let wants_location = self.shared.borrow().spell_state.targeting.wants_location();
                self.bind_location_cursor_here(script, point, may_cast);
                if wants_location {
                    return;
                }
            }
            // The source keeps the cursor when nothing bound. The empty-world
            // select leg still runs after a failed terrain bind or a sky click.
        }
        let mut at = Signalled::capture(self);
        let debt = if let Some(object) = pick.unit {
            self.greet_selection(pick, object);
            self.selection_step(may_cast, |commit, _, _, _, _, _| {
                if plate {
                    commit.owing(|commit| commit.commit(object, object.guid))
                } else {
                    commit.click_unit(object, object.guid)
                }
            })
        } else {
            if pick.corpse.is_some() || pick.refused {
                return;
            }
            if !(deselect && (script.cursor_payload().is_none() || pick.world_distance.is_finite()))
            {
                return;
            }
            self.selection_step(false, |commit, _, _, _, _, _| commit.clear_target())
        };
        self.finish_casts(script);
        selection::host::settle(self, script, &mut at, debt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn context(now: f32, travel: Option<[f32; 2]>) -> ClickContext {
        ClickContext {
            now,
            frame_travel: travel,
            ..Default::default()
        }
    }
    #[test]
    fn free_window_and_ceiling_are_decidable_without_a_motion_owner() {
        assert_eq!(
            PressGesture::new(0., false).release(context(0.199, None)),
            Release::Click
        );
        assert_eq!(
            PressGesture::new(0., false).release(context(0.200, None)),
            Release::TravelUnbound
        );
        assert_eq!(
            PressGesture::new(0., false).release(context(0.800, None)),
            Release::Drag
        );
        assert_eq!(
            PressGesture::new(0., false).release(context(f32::NAN, None)),
            Release::Drag
        );
    }
    #[test]
    fn source_requested_travel_and_release_frame_share_the_same_strict_threshold() {
        let mut gesture = PressGesture::new(0., true);
        gesture.add_travel(1.0 * std::f32::consts::PI / 180., 0.);
        assert_eq!(
            gesture.release(context(0.7, Some([1.25 * std::f32::consts::PI / 180., 0.]))),
            Release::Drag
        );
        assert_eq!(
            gesture.release(context(0.7, Some([0., 0.]))),
            Release::Click
        );
    }
    #[test]
    fn release_uses_its_press_pick_once_and_cover_disarms_the_old_world() {
        let mut state = ClickState::default();
        state.context = context(10., Some([0., 0.]));
        let press = ClickPick {
            object: Some(42),
            object_distance: 3.,
            ..Default::default()
        };
        state.arm(ClickMode::Select, Some([1., 2.]), Some(press));
        state.context.now = 10.1;
        assert_eq!(state.release(), Some(Ok((ClickMode::Select, press))));
        assert_eq!(state.release(), None);
        state.arm(ClickMode::Select, None, Some(press));
        state.context.covering = true;
        assert_eq!(state.release(), None);
        assert!(state.armed.is_none());
    }
}
