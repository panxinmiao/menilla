//! Native follow and click-to-move host legs from benilla 63167449.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_ui::script::{
    by_name::{Filter, Match},
    FollowRequest, ScriptValue, UiScript,
};
use menilla_session::ClientCommand;

use super::{
    control::ApproachVerb,
    host::{self, SharedState},
    selection::{by_name, ObjectRef},
    selection_host, ClientHost,
};

impl ClientHost {
    pub(super) fn follow_here(&mut self, script: &mut UiScript, request: FollowRequest) {
        let (object, name) = match self.follow_target(&request) {
            Ok(Some(start)) => start,
            Ok(None) => return,
            Err(key) => return host::display_key(script, &self.shared, key),
        };
        self.stop_auto_move_here(script);
        let s = self.shared.borrow();
        if !s
            .objects
            .object(object.guid)
            .is_some_and(|o| o.allocation == object.allocation)
        {
            return;
        }
        s.controller.borrow_mut().arm_follow(object);
        drop(s);
        script.fire_event("AUTOFOLLOW_BEGIN", vec![ScriptValue::Str(name)]);
        script.signal_point(self);
    }

    fn follow_target(
        &self,
        request: &FollowRequest,
    ) -> Result<Option<(ObjectRef, String)>, &'static str> {
        let s = self.shared.borrow();
        let audience = selection_host::audience(&s, &self.catalogs);
        let (guid, missing) = match request {
            FollowRequest::ByUnit(token) => (
                selection_host::resolve_token(&s, token),
                "ERR_GENERIC_NO_TARGET",
            ),
            FollowRequest::ByName { name, .. } if name.is_empty() => {
                (s.selection.guid, "ERR_GENERIC_NO_TARGET")
            }
            FollowRequest::ByName { name, exact } => (
                by_name::resolve(
                    &audience,
                    name,
                    by_name::NameSearch::PlayerOnly,
                    Filter::AssistableAlive,
                    if *exact {
                        Match::ExactOnly
                    } else {
                        Match::PrefixOk
                    },
                )
                .map(|pick| pick.guid),
                "ERR_UNIT_NOT_FOUND",
            ),
        };
        let guid = guid.ok_or(missing)?;
        let target = s
            .objects
            .object(guid)
            .filter(|o| o.is_unit())
            .ok_or(missing)?;
        let mover_guid = s
            .objects
            .mover()
            .or(s.objects.active_player())
            .filter(|_| !s.objects.control_lost)
            .ok_or("ERR_GENERIC_NO_TARGET")?;
        let mover = s
            .objects
            .object(mover_guid)
            .filter(|o| o.is_unit())
            .ok_or("ERR_GENERIC_NO_TARGET")?;
        if mover_guid == guid {
            return Ok(None);
        }
        let relations = s.relations(&self.catalogs);
        let cooperates = relations
            .unit(mover_guid)
            .zip(relations.unit(guid))
            .is_some_and(|(a, b)| relations.get().can_cooperate(&a, &b));
        if !benilla_protocol::guid::is_player(guid) || !cooperates {
            return Err("ERR_INVALID_FOLLOW_TARGET");
        }
        let own = &mover.fields;
        if own.unit_is_dead() {
            return Err("ERR_PLAYER_DEAD");
        }
        if own.unit_flags() & 0x40000 != 0 {
            return Err("ERR_GENERIC_STUNNED");
        }
        if own.unit_channel_spell() != 0 {
            return Err("ERR_TOOBUSYTOFOLLOW");
        }
        let name = s
            .names
            .resolve_unit(guid, None, super::query_cache::Ask::Read)
            .unwrap_or_default()
            .to_owned();
        Ok(Some((ObjectRef::of(guid, target), name)))
    }

    fn stop_auto_move(&self) -> bool {
        self.shared.borrow().controller.borrow_mut().cancel_auto_move()
    }

    pub(super) fn stop_auto_move_here(&mut self, script: &mut UiScript) {
        if self.stop_auto_move() {
            self.signal_follow_end(script);
        }
    }

    pub(super) fn stop_mover_auto_move_here(
        &mut self,
        script: Option<&mut UiScript>,
        guid: u64,
        input_tick: bool,
    ) {
        let stop = {
            let shared = self.shared.borrow();
            let objects = &shared.objects;
            objects.mover() == Some(guid)
                && (!input_tick
                    || objects.object(guid).is_some_and(|record| {
                        shared
                            .controller
                            .borrow()
                            .input_tick_tears_down(&record.fields, shared.far_sight.on())
                    }))
        };
        if stop && self.stop_auto_move() {
            if let Some(script) = script {
                self.signal_follow_end(script);
            }
        }
    }

    pub(super) fn signal_follow_end(&mut self, script: &mut UiScript) {
        script.fire_event("AUTOFOLLOW_END", vec![]);
        script.signal_point(self);
    }

    pub(super) fn arm_object_approach_here(
        &mut self,
        script: &mut UiScript,
        object: ObjectRef,
        verb: ApproachVerb,
        stop: f32,
    ) -> bool {
        {
            let s = self.shared.borrow();
            if !can_auto_interact(&s)
                || s.objects.active_player() == Some(object.guid)
                || s.objects
                    .object(object.guid)
                    .is_none_or(|o| o.allocation != object.allocation || o.pose().is_none())
            {
                return false;
            }
        }
        // The source reports the follow's end after the click's arm has run.
        let (ended_follow, armed) = {
            let s = self.shared.borrow();
            let mut control = s.controller.borrow_mut();
            let ended_follow = control.cancel_auto_move();
            let armed = control.arm_object_approach(&s.objects, &s.commands, object, verb, stop);
            (ended_follow, armed)
        };
        if !armed {
            host::display_key(script, &self.shared, "ERR_AUTOFOLLOW_TOO_FAR");
        }
        if ended_follow {
            self.signal_follow_end(script);
        }
        armed
    }

    pub(super) fn arm_click_approach_here(
        &mut self,
        script: &mut UiScript,
        point: Option<[f32; 3]>,
        ray: Option<[f32; 3]>,
    ) {
        if point.is_none() && ray.is_none() {
            return;
        }
        let ended_follow = {
            let s = self.shared.borrow();
            if !can_auto_interact(&s) {
                return;
            }
            let mut control = s.controller.borrow_mut();
            let ended_follow = control.cancel_auto_move();
            control.arm_click_approach(&s.objects, &s.commands, point, ray);
            ended_follow
        };
        if ended_follow {
            self.signal_follow_end(script);
        }
    }

    pub(super) fn arm_attack_approach_here(&mut self, script: &mut UiScript, target: ObjectRef) {
        let (ended_follow, started) = {
            let s = self.shared.borrow();
            if !can_auto_interact(&s) {
                return;
            }
            let mut control = s.controller.borrow_mut();
            let ended_follow = control.cancel_auto_move();
            let started = control.arm_attack_approach(&s.objects, &s.commands, target);
            (ended_follow, started)
        };
        if started == Some(false) {
            host::display_key(script, &self.shared, "ERR_AUTOFOLLOW_TOO_FAR");
        }
        if ended_follow {
            self.signal_follow_end(script);
        }
    }

    pub(super) fn approach_arrived_here(
        &mut self,
        script: &mut UiScript,
        target: ObjectRef,
        verb: ApproachVerb,
    ) {
        let ready = {
            let s = self.shared.borrow();
            let Some(o) = s
                .objects
                .object(target.guid)
                .filter(|o| o.allocation == target.allocation)
            else {
                return;
            };
            match verb {
                ApproachVerb::Talk => {
                    let Some(me) = s.objects.active_player().and_then(|g| s.objects.object(g))
                    else {
                        return;
                    };
                    if self.form_bars_npc_interaction(me.fields.unit_shapeshift_form()) {
                        drop(s);
                        host::display_key(script, &self.shared, "ERR_CANT_INTERACT_SHAPESHIFTED");
                        return;
                    }
                    o.is_unit()
                        && s.interaction_guid != Some(target.guid)
                        && squared_distance(me, o).is_some_and(|d| d.is_nan() || d <= 30.864)
                }
                ApproachVerb::Loot => {
                    // 0x60fa41 looks up Unit/Player only. A separate corpse
                    // object can be walked to but its mode-6 replay sends nothing.
                    let Some(me) = s.objects.active_player().and_then(|g| s.objects.object(g))
                    else {
                        return;
                    };
                    let reach =
                        (me.fields.unit_combat_reach() + o.fields.unit_combat_reach() + 1.333_33)
                            .max(5.);
                    o.is_unit()
                        && o.fields.unit_lootable()
                        && s.loot_latch.0.is_none()
                        && s.controller.borrow().spell_move_flags(&s.objects) & 0x20ff == 0
                        && (can_auto_interact(&s)
                            || squared_distance(me, o).is_some_and(|d| d <= reach * reach))
                }
                ApproachVerb::Use => true,
                ApproachVerb::Skin => true,
            }
        };
        if !ready {
            return;
        }
        match verb {
            ApproachVerb::Talk => self.talk_ladder_here(script, target),
            ApproachVerb::Loot => self.send_loot_here(target),
            ApproachVerb::Use => self.use_gameobject_here(script, target, true),
            ApproachVerb::Skin => {
                let spell = {
                    let s = self.shared.borrow();
                    let learned = &s.action_state.learned;
                    let kind = s
                        .objects
                        .object(target.guid)
                        .and_then(|o| o.fields.created_as());
                    use benilla_protocol::messages::ObjectType;
                    match kind {
                        Some(ObjectType::Corpse | ObjectType::Player) => learned.skin_player_corpse,
                        Some(ObjectType::Unit) => learned.skinning,
                        _ => None,
                    }
                };
                if let Some(spell) = spell {
                    // Arrival uses the VM to run the cast but has no auto-loot store.
                    self.body_cast_here(script, spell, target, true);
                }
            }
        }
        script.signal_point(self);
    }

    pub(super) fn send_loot_here(&mut self, object: ObjectRef) {
        let mut s = self.shared.borrow_mut();
        if s.objects
            .object(object.guid)
            .is_some_and(|r| r.allocation == object.allocation)
        {
            if s.commands
                .send(ClientCommand::Loot { guid: object.guid })
                .is_err()
            {
                s.errors.push("world command owner closed: Loot".into());
            }
            s.loot_latch.0 = Some(object.guid);
        }
    }
}

pub(super) fn squared_distance(
    a: &menilla_session::world::ObjectRecord,
    b: &menilla_session::world::ObjectRecord,
) -> Option<f32> {
    let (a, b) = a.pose().zip(b.pose())?;
    Some(
        myth::math::Vec3::from_array(a.position)
            .distance_squared(myth::math::Vec3::from_array(b.position)),
    )
}

pub(super) fn can_auto_interact(s: &SharedState) -> bool {
    s.cvars.flag("AutoInteract").unwrap_or(false)
        && !s.objects.control_lost
        && s.objects.active_player().is_some_and(|player| {
            s.objects.mover().is_none_or(|mover| mover == player)
                && s.objects
                    .object(player)
                    .is_some_and(|o| o.fields.unit_health().unwrap_or(0) > 0)
        })
}
