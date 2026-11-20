//! Source right-unit dispatcher over the latched canonical allocation.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{
    auto_move::{can_auto_interact, squared_distance},
    control::{ApproachVerb, RANGE_STOP_FRACTION, TALK_STOP},
    host::{self, SharedState},
    selection::{self, host::Signalled, ObjectRef},
    selection_click::{ClickBoundary, ClickPick},
    ClientCatalogs, ClientHost, HostAction,
};
use super::*;
use benilla_protocol::messages::ObjectType;
use menilla_session::world::ObjectRecord;

#[cfg(test)]
#[path = "interaction_tests.rs"]
mod tests;

const CORPSE_REACH: f32 = 5.;
const SKINNABLE: u32 = 0x0400_0000;

fn body_reach(player: &ObjectRecord, body: &ObjectRecord) -> f32 {
    if body.is_unit() {
        (player.fields.unit_combat_reach() + body.fields.unit_combat_reach() + 1.333_33).max(5.)
    } else {
        CORPSE_REACH
    }
}

pub(crate) fn attack_fork(s: &SharedState, catalogs: &ClientCatalogs, guid: u64) -> bool {
    let Some(o) = s.objects.object(guid).filter(|r| r.is_unit()) else {
        return false;
    };
    let live = !o.fields.unit_is_dead() || o.fields.unit_dynflag_dead();
    let rel = s.relations(catalogs);
    let Some((a, b)) = rel.me().zip(rel.unit(guid)) else {
        return false;
    };
    live && !rel.get().can_interact(&a, &b) && rel.get().can_attack(&a, &b)
}
impl ClientHost {
    fn interaction_boundary(&self, guid: Option<u64>, operation: &'static str) {
        self.shared
            .borrow_mut()
            .actions
            .push(HostAction::Loot(LootEffect::Interaction {
                guid,
                operation,
            }));
    }
    fn right_corpse_pick(&mut self, script: &mut UiScript, corpse: ObjectRef, may_cast: bool) {
        let (mounted, lootable, skin) = {
            let s = self.shared.borrow();
            let Some(body) = s.objects.object(corpse.guid).filter(|body| {
                body.allocation == corpse.allocation
                    && body.fields.created_as() == Some(ObjectType::Corpse)
            }) else {
                return;
            };
            let Some(me) = s.objects.active_player().and_then(|g| s.objects.object(g)) else {
                return;
            };
            (
                me.fields.unit_mount_display_id() != 0,
                body.fields.corpse_lootable(),
                s.action_state
                    .learned
                    .skin_player_corpse
                    .filter(|_| body.fields.corpse_pvp_insignia()),
            )
        };
        // The corpse's virtual interact slot 0x5d6bf0 does not select a unit.
        if !mounted && lootable {
            self.loot_body_here(script, corpse);
        } else if let Some(spell) = skin {
            // As in the pinned comparison, ordinary 1.12.1 spellbooks leave
            // the insignia latch empty. No release/reclaim is sent on a click.
            self.skin_body_here(script, corpse, spell, may_cast);
        }
    }

    fn loot_body_here(&mut self, script: &mut UiScript, body: ObjectRef) {
        let (stand, active_mover, walk) = {
            let s = self.shared.borrow();
            let Some(me) = s.objects.active_player().and_then(|g| s.objects.object(g)) else {
                return;
            };
            (
                me.fields.unit_stand_state(),
                s.objects.mover() == s.objects.active_player(),
                can_auto_interact(&s),
            )
        };
        if stand != 0 {
            host::display_key(script, &self.shared, "ERR_LOOT_NOTSTANDING");
            return;
        }
        if active_mover {
            self.set_loot_interaction_here(script);
        }
        // CanLootNow is re-read after the synchronous SetAutoLoot sweep.
        let (distance, reach) = {
            let s = self.shared.borrow();
            let Some(target) = s
                .objects
                .object(body.guid)
                .filter(|r| r.allocation == body.allocation)
            else {
                return;
            };
            let Some(me) = s.objects.active_player().and_then(|g| s.objects.object(g)) else {
                return;
            };
            let distance = squared_distance(me, target);
            let reach = body_reach(me, target);
            if s.loot_latch.0.is_some()
                || s.controller.borrow().spell_move_flags(&s.objects) & 0x20ff != 0
                || !(can_auto_interact(&s) || distance.is_some_and(|d| d <= reach * reach))
            {
                return;
            }
            (distance, reach)
        };
        if walk
            && distance.is_some_and(|d| d > reach * reach)
            && self.arm_object_approach_here(script, body, ApproachVerb::Loot, reach.sqrt())
        {
            return;
        }
        self.send_loot_here(body);
    }

    fn skin_body_here(
        &mut self,
        script: &mut UiScript,
        body: ObjectRef,
        spell: u32,
        may_cast: bool,
    ) {
        let approach = {
            let s = self.shared.borrow();
            let Some(target) = s
                .objects
                .object(body.guid)
                .filter(|r| r.allocation == body.allocation)
            else {
                return;
            };
            let Some(me) = s.objects.active_player().and_then(|g| s.objects.object(g)) else {
                return;
            };
            let reach = body_reach(me, target);
            (can_auto_interact(&s)
                && !squared_distance(me, target).is_some_and(|d| d <= reach * reach))
            .then_some(RANGE_STOP_FRACTION * reach)
        };
        // InteractWithSpell 0x5f05e0 samples Shift now. Its store belongs
        // after the cast's listeners (or after the movement arm).
        let byte = self.loot_interaction_byte(script);
        if let Some(stop) = approach {
            self.arm_object_approach_here(script, body, ApproachVerb::Skin, stop);
        } else {
            self.body_cast_here(script, spell, body, may_cast);
        }
        self.set_interaction_loot_byte(script, byte);
    }

    pub(crate) fn right_pick(
        &mut self,
        script: &mut UiScript,
        pick: ClickPick,
        plate: bool,
        may_cast: bool,
    ) {
        let carried_payload = script.cursor_payload().is_some();
        let charmed = {
            let s = self.shared.borrow();
            s.objects
                .active_player()
                .and_then(|g| s.objects.object(g))
                .is_some_and(|r| r.fields.unit_charmed_by().is_some())
        };
        if !plate {
            if (pick.unit.is_some() || pick.corpse.is_some() || pick.object.is_some()) && !charmed {
                script.clear_preview_payload();
            } else {
                script.clear_cursor_payload();
            }
        }
        if !plate && charmed {
            return;
        }
        let go_nearer = pick.object.is_some()
            && (pick.unit.is_none() && pick.corpse.is_none()
                || pick.object_distance < pick.unit_distance);
        if go_nearer {
            if let Some(object) = pick.object_ref {
                self.use_gameobject_press_here(script, object, pick.object_cursor, may_cast);
            }
            return;
        }
        if let Some(corpse) = pick.corpse {
            self.right_corpse_pick(script, corpse, may_cast);
            return;
        }
        let Some(object) = pick.unit else {
            if !plate {
                self.arm_click_approach_here(
                    script,
                    pick.world_point,
                    pick.ray.filter(|_| !carried_payload),
                );
            }
            return;
        };
        if !self
            .shared
            .borrow()
            .objects
            .object(object.guid)
            .is_some_and(|r| r.allocation == object.allocation)
        {
            return;
        }
        let mut at = Signalled::capture(self);
        let debt = self.selection_step(may_cast, |c, _, _, _, _, _| {
            c.owing(|c| c.commit(object, object.guid))
        });
        self.finish_casts(script);
        selection::host::settle(self, script, &mut at, debt);
        // The dispatcher still reads the press's Entity after selection listeners;
        // a destroyed/reused GUID cannot lend its new descriptor to this click.
        let facts = {
            let s = self.shared.borrow();
            let Some(target) = s
                .objects
                .object(object.guid)
                .filter(|r| r.allocation == object.allocation)
            else {
                return;
            };
            let Some(me) = s.objects.active_player().and_then(|g| s.objects.object(g)) else {
                return;
            };
            let target_fields = &target.fields;
            let own = &me.fields;
            let distance = me.pose().zip(target.pose()).map(|(a, b)| {
                a.position
                    .into_iter()
                    .zip(b.position)
                    .map(|(a, b)| (a - b) * (a - b))
                    .sum::<f32>()
            });
            let auto = s.cvars.flag("AutoInteract").unwrap_or(false)
                && own.unit_health().unwrap_or(0) > 0
                && s.objects
                    .mover()
                    .is_none_or(|g| Some(g) == s.objects.active_player())
                && !s.objects.control_lost;
            let rel = s.relations(&self.catalogs);
            let interacts = rel
                .me()
                .zip(rel.unit(object.guid))
                .is_some_and(|(a, b)| rel.get().can_interact(&a, &b));
            (
                target_fields.unit_is_dead() && !target_fields.unit_dynflag_dead(),
                target_fields.unit_lootable(),
                own.unit_mount_display_id() != 0,
                s.action_state
                    .learned
                    .skinning
                    .filter(|_| target_fields.unit_flags() & SKINNABLE != 0),
                distance,
                auto,
                interacts,
                own.unit_shapeshift_form(),
                own.is_dead_or_ghost(),
            )
        };
        let (dead, lootable, mounted, skin, distance, auto, interacts, form, own_dead) = facts;
        if pick.attack_fork {
            if own_dead || mounted {
                self.interaction_boundary(Some(object.guid), "NPC greeting after refused attack");
                return;
            }
            self.arm_attack_approach_here(script, object);
            let mut at = Signalled::capture(self);
            let debt = self.selection_step(may_cast, |c, _, _, _, _, _| {
                c.owing(|c| c.start_attack(object.guid))
            });
            selection::host::settle(self, script, &mut at, debt);
            return;
        }
        if dead {
            if mounted || !lootable {
                if let Some(spell) = skin {
                    self.skin_body_here(script, object, spell, may_cast);
                }
            } else {
                self.loot_body_here(script, object);
            }
            return;
        }
        if !interacts {
            self.shared
                .borrow_mut()
                .actions
                .push(HostAction::ClickBoundary(ClickBoundary::NpcGreeting {
                    guid: object.guid,
                }));
            return;
        }
        let barred = self
            .catalogs
            .spells
            .as_ref()
            .and_then(|s| s.forms.get(&u32::from(form)))
            .is_some_and(|f| f.flags & 8 == 0);
        if barred {
            host::display_key(script, &self.shared, "ERR_CANT_INTERACT_SHAPESHIFTED");
            return;
        }
        if !distance.is_some_and(|d| d.is_nan() || d <= 30.864) {
            if auto {
                self.arm_object_approach_here(script, object, ApproachVerb::Talk, TALK_STOP);
            }
            return;
        }
        if self.shared.borrow().interaction_guid == Some(object.guid) {
            return;
        }
        self.talk_ladder_here(script, object);
    }
}
