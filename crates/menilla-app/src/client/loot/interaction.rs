//! Source right-unit dispatcher over the latched canonical allocation.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{
    host::{self, SharedState},
    selection::{self, host::Signalled},
    selection_click::{ClickBoundary, ClickPick},
    ClientCatalogs, ClientHost, HostAction,
};
use super::*;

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
    pub(crate) fn right_pick(
        &mut self,
        script: &mut UiScript,
        pick: ClickPick,
        plate: bool,
        may_cast: bool,
    ) {
        let charmed = {
            let s = self.shared.borrow();
            s.objects
                .active_player()
                .and_then(|g| s.objects.object(g))
                .is_some_and(|r| r.fields.unit_charmed_by().is_some())
        };
        if !plate && charmed {
            return;
        }
        let go_nearer = pick.object.is_some()
            && (pick.unit.is_none() && pick.corpse.is_none()
                || pick.object_distance < pick.unit_distance);
        if go_nearer {
            self.interaction_boundary(pick.object, "GameObject template/lock/strategy dispatcher");
            return;
        }
        if pick.corpse.is_some() {
            self.interaction_boundary(
                pick.corpse,
                "corpse-object allocation and insignia dispatcher",
            );
            return;
        }
        let Some(object) = pick.unit else {
            self.interaction_boundary(
                None,
                if pick.world_point.is_some() {
                    "Click-to-Move ground approach"
                } else {
                    "Click-to-Move sky approach"
                },
            );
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
                own.unit_stand_state(),
                s.objects.mover() == s.objects.active_player(),
                distance,
                auto,
                interacts,
                target_fields.unit_npc_flags(),
                own.unit_shapeshift_form(),
                own.is_dead_or_ghost(),
            )
        };
        let (
            dead,
            lootable,
            mounted,
            stand,
            active_mover,
            distance,
            auto,
            interacts,
            npc_flags,
            form,
            own_dead,
        ) = facts;
        if pick.attack_fork {
            if own_dead || mounted {
                self.interaction_boundary(Some(object.guid), "NPC greeting after refused attack");
                return;
            }
            self.interaction_boundary(Some(object.guid), "melee approach/face");
            let mut at = Signalled::capture(self);
            let debt = self.selection_step(may_cast, |c, _, _, _, _, _| {
                c.owing(|c| c.start_attack(object.guid))
            });
            selection::host::settle(self, script, &mut at, debt);
            return;
        }
        if dead {
            if mounted || !lootable {
                if self
                    .shared
                    .borrow()
                    .objects
                    .object(object.guid)
                    .is_some_and(|r| r.fields.unit_flags() & 0x0400_0000 != 0)
                {
                    self.interaction_boundary(
                        Some(object.guid),
                        "skinning known-spell/interaction cast",
                    );
                }
                return;
            }
            if stand != 0 {
                host::display_key(script, &self.shared, "ERR_LOOT_NOTSTANDING");
                return;
            }
            if active_mover {
                self.set_loot_interaction_here(script);
            }
            // CanLootNow is re-read after SetAutoLoot's synchronous sweep listeners.
            let (latched, moving, distance, reach, auto) = {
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
                let distance = me.pose().zip(target.pose()).map(|(a, b)| {
                    a.position
                        .into_iter()
                        .zip(b.position)
                        .map(|(a, b)| (a - b) * (a - b))
                        .sum::<f32>()
                });
                let reach =
                    (target.fields.unit_combat_reach() + me.fields.unit_combat_reach() + 1.333_33)
                        .max(5.);
                let moving = s.controller.borrow().spell_move_flags(&s.objects) & 0x20ff != 0;
                let auto = s.cvars.flag("AutoInteract").unwrap_or(false)
                    && me.fields.unit_health().unwrap_or(0) > 0
                    && s.objects
                        .mover()
                        .is_none_or(|g| Some(g) == s.objects.active_player())
                    && !s.objects.control_lost;
                (s.loot_latch.0.is_some(), moving, distance, reach, auto)
            };
            if latched || moving || !(auto || distance.is_some_and(|d| d <= reach * reach)) {
                return;
            }
            if auto && distance.is_some_and(|d| d > reach * reach) {
                self.interaction_boundary(Some(object.guid), "loot Click-to-Move approach");
                return;
            }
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
                self.interaction_boundary(Some(object.guid), "NPC Click-to-Move talk approach");
            }
            return;
        }
        if self.shared.borrow().interaction_guid == Some(object.guid) {
            return;
        }
        // GOSSIP is unconditionally the first source service arm. Other windows
        // need their real quest-status, latch and opener consumers, retained as debt.
        if npc_flags & 1 != 0 {
            let _ = self
                .shared
                .borrow()
                .commands
                .send(ClientCommand::GossipHello { guid: object.guid });
            self.interaction_boundary(Some(object.guid), "talk gesture and gossip response window");
        } else {
            self.interaction_boundary(Some(object.guid), "NPC source service ladder/window owner");
        }
    }
}
