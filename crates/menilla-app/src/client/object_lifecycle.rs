//! Packet deactivation and animation unhold share the original object observers.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use selection::ObjectRef;

pub(super) enum Change<'a> {
    Packet(&'a SessionEvent),
    FinishedPlay(ObjectRef),
}

impl NativeSession {
    pub(super) fn apply_object_change(
        &mut self,
        change: Change<'_>,
        bindings: &mut impl WorldHost,
        profile: Option<&mut pump_profile::PumpProfile>,
    ) -> Option<Vec<ObjectNotice>> {
        let unknown = self
            .world_ui
            .as_ref()
            .map(|ui| ui.script.unknown_object_text());
        let mut retiring_facts = Vec::new();
        let mut closed_loot_source = false;
        let started = profile.as_ref().map(|_| std::time::Instant::now());
        let notices = {
            let mut shared = self.shared.borrow_mut();
            let SharedState {
                objects,
                group,
                names,
                commands,
                committed_zone,
                selection,
                casting_items,
                attack,
                spell_state,
                loot,
                loot_latch,
                gameobject_animations,
                ..
            } = &mut *shared;
            let releases = &mut self.selection_releases;
            let items = &mut self.item_lane;
            let mut deactivate = |objects: &ObjectWorld, guid: u64| {
                retiring_facts.push((
                    guid,
                    RetiringDriverFacts {
                        engaged: attack.engaged(guid),
                        looting: loot::kneels(objects, loot_latch, guid),
                    },
                ));
                if loot.source() == Some(guid)
                    && objects.object(guid).is_some_and(|r| r.fields.is_item())
                {
                    loot::end_loot_window_on_its_item(
                        loot,
                        loot_latch,
                        commands,
                        Some(casting_items),
                    );
                    closed_loot_source = true;
                }
                if let Some(n) = inventory::net::deactivate(objects, casting_items, guid) {
                    // CGItem_C::Deactivate cancels only a cast whose pending
                    // record names this item (0x5d86ab, 0x5d86c4). The cursor
                    // clear and inventory watcher follow on the same lane.
                    if spell_state.pending.record_item() == Some(guid) {
                        spell_state.cancel_reaping(
                            true,
                            false,
                            0x1c,
                            self.catalogs.spells.as_ref().map(|spells| &spells.catalog),
                            objects.active_player(),
                            commands,
                        );
                        items.extend(spell_state.take_effects().into_iter().map(|(stamp, effect)| {
                            (
                                stamp,
                                relation_host::PacketNotice::Combat(combat_lane::CombatNotice::Spell(effect)),
                            )
                        }));
                    }
                    items.push((group::stamp(), relation_host::PacketNotice::Inventory(n)));
                }
                group_host::deactivate_member(
                    group,
                    objects,
                    names,
                    guid,
                    *committed_zone,
                    unknown.as_deref(),
                    commands,
                    true,
                );
                if objects.self_guid() == Some(guid) {
                    for notice in world_dialog::Notice::stop_timers() {
                        items.push((
                            group::stamp(),
                            relation_host::PacketNotice::WorldDialog(notice),
                        ));
                    }
                }
                if objects.object(guid).is_some_and(|unit| unit.is_unit()) {
                    items.push((
                        group::stamp(),
                        relation_host::PacketNotice::Field(relation_host::FieldNotice::UnitGone(guid)),
                    ));
                }
                let me = objects
                    .self_guid()
                    .map(|guid| (guid, objects.object(guid).map(|o| &o.fields)));
                let keeps = group.member_or_pet(guid, me, |g| objects.object(g).map(|o| &o.fields));
                if selection.unit_released(guid, keeps) {
                    releases.push((group::stamp(), guid));
                }
            };
            match change {
                Change::Packet(event) => objects.apply_at_with_play_holds(
                    event,
                    std::time::Instant::now(),
                    bindings.motion_world(),
                    &mut |guid, record| gameobject_animations.hold_at_release(guid, record),
                    &mut deactivate,
                ),
                Change::FinishedPlay(object) => Some(objects.release_after_play_observed(
                    object.guid,
                    object.allocation,
                    &mut deactivate,
                )),
            }
        };
        if let (Some(profile), Some(start)) = (profile, started) {
            profile.record(pump_profile::Stage::ObjectApply, start);
        }
        if closed_loot_source && self.world_ui.is_none() {
            ClientHost::new(self.shared.clone(), self.catalogs.clone()).loot_drain_without_vm();
        }
        let departing_motion = self.shared.borrow_mut().objects.take_deactivated_motion();
        for handoff in departing_motion {
            let driver = retiring_facts
                .iter()
                .find(|(guid, _)| *guid == handoff.guid)
                .map(|(_, facts)| *facts);
            bindings.deactivating_motion(handoff, driver);
        }
        if notices
            .as_ref()
            .is_some_and(|notes| notes.iter().any(|n| matches!(n, ObjectNotice::Released(_))))
        {
            // Group-kept release drops only the held identity, quietly.
            self.seat_selection_lifetime();
        }
        notices
    }

    pub(super) fn observe_object_notice(&mut self, notice: &ObjectNotice) {
        self.shared.borrow_mut().quest_queries.notice(notice);
        {
            let mut shared = self.shared.borrow_mut();
            shared.reconcile_afk(notice);
            shared.gameobject_animations.notice(notice);
            let SharedState {
                objects,
                worn,
                selection,
                attack,
                sheaths,
                group,
                ..
            } = &mut *shared;
            worn.notice(notice, objects.self_guid(), || {
                self.names_watch
                    .display_rebuild_owner(notice, objects, Some(&self.catalogs.creatures))
                    .is_some()
            });
            attack.notice(notice);
            sheaths.notice(notice);
            match *notice {
                ObjectNotice::CreateHook(guid) | ObjectNotice::ReactivatedEnd(guid) => {
                    if let Some(object) = objects.object(guid) {
                        if object.is_unit() {
                            selection.object_held(guid, object);
                        }
                        if object.fields.created_as()
                            == Some(benilla_protocol::messages::ObjectType::Player)
                        {
                            group.member_object(guid, true);
                        }
                    }
                }
                _ => {}
            }
        }
        if matches!(
            notice,
            ObjectNotice::CreateHook(_) | ObjectNotice::ReactivatedEnd(_)
        ) {
            self.seat_selection_lifetime();
        }
        let mut combat_places = self.combat_object_notice(notice);
        if let Some((index, notice)) = self.shared.borrow().far_sight_notice(notice) {
            combat_places.push(((index, false), relation_host::FieldNotice::FarSight(notice)));
        }
        {
            let s = self.shared.borrow();
            token_watches(notice, &s, &mut combat_places);
            combat_places.extend(
                quest_log::watch::notice(notice, &s.objects)
                    .into_iter()
                    .map(|p| {
                        (
                            (p.range, p.object),
                            relation_host::FieldNotice::QuestLog(p.notice),
                        )
                    }),
            );
        }
        {
            let shared = self.shared.borrow();
            if let Some((start, explored)) = world_map::explored_notice(notice, &shared.objects) {
                combat_places.push((
                    (start, true),
                    relation_host::FieldNotice::WorldMapExplored(explored),
                ));
            }
            if let Some((place, progression)) = talent_host::field_notices(notice, &shared.objects)
            {
                combat_places.extend(progression.into_iter().map(|n| (place, n)));
            } else if let Some((place, passes)) = trainer::field_passes(notice, &shared.objects) {
                combat_places
                    .extend((0..passes).map(|_| (place, relation_host::FieldNotice::TrainerPass)));
            }
            if let Some(n) = merchant::net::field_notice(notice, &shared.objects) {
                combat_places.push((
                    (n.range, n.object),
                    relation_host::FieldNotice::Merchant(n.notice),
                ));
            }
            if let Some(index) = bank_host::bank_slot_change(notice, &shared.objects) {
                combat_places.push(((index, true), relation_host::FieldNotice::BankBagSlots));
            }
            if let Some((index, n)) = guild_host::field_notice(notice, &shared.objects) {
                combat_places.push(((index, true), relation_host::FieldNotice::Guild(n)));
                if matches!(notice, ObjectNotice::Field { guid, index: 191, .. }
                    if Some(*guid) == shared.objects.self_guid())
                {
                    combat_places
                        .push(((191, true), relation_host::FieldNotice::RecruitmentCascade));
                }
            }
            if let Some((index, event)) = player_interaction::honor_watch(notice, &shared.objects) {
                combat_places.push((
                    (index, true),
                    relation_host::FieldNotice::PlayerHonor(event),
                ));
            }
            if let Some(index) = trade_host::purse_change(notice, &shared.objects) {
                combat_places.push(((index, true), relation_host::FieldNotice::TradePurse));
            }
            if let Some((place, n)) = npc_session::field_notice(notice, &shared.objects) {
                combat_places.push((place, relation_host::FieldNotice::Npc(n)));
            }
            if let ObjectNotice::CreateHook(guid) = notice {
                if let Some(object) = shared.objects.object(*guid).filter(|r| {
                    r.fields.object_type()
                        == Some(benilla_protocol::messages::ObjectType::GameObject)
                }) {
                    shared
                        .gameobjects
                        .request_at_create(*guid, &object.fields, &shared.commands);
                }
            }
        }
        {
            let mut shared = self.shared.borrow_mut();
            let SharedState {
                inventory,
                objects,
                casting_items,
                commands,
                ..
            } = &mut *shared;
            combat_places.extend(
                inventory
                    .object_notice(notice, objects, casting_items, commands)
                    .into_iter()
                    .map(|p| {
                        (
                            (p.range, p.object),
                            relation_host::FieldNotice::Inventory(p.notice),
                        )
                    }),
            );
        }
        let death_places = self.death_object_notice(notice);
        {
            let shared = self.shared.borrow();
            let index = match notice {
                ObjectNotice::Field { index, .. } | ObjectNotice::FieldVisit { index, .. } => {
                    *index
                }
                _ => 0,
            };
            // At flags46 the type reaction/tutorial precedes UnitAura;
            // the generic UNIT_FLAGS bridge follows it. Other source
            // ranges retain their original start/list ordering.
            for n in relation_watch::notice(notice, &shared.objects) {
                let bridge = matches!(n, relation_watch::RelationNotice::Bridge { .. });
                // The visible-equipment bridge spans every slot. Its range starts
                // before each weapon's watch even when both fire on the same word.
                let range = match &n {
                    relation_watch::RelationNotice::Bridge {
                        event: "UNIT_INVENTORY_CHANGED",
                        ..
                    } => benilla_protocol::field::FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR,
                    _ => index,
                };
                let position = if index == 46 && !bridge {
                    combat_places
                        .iter()
                        .position(|(_, n)| matches!(n, relation_host::FieldNotice::Aura(_)))
                        .unwrap_or(combat_places.len())
                } else {
                    combat_places.len()
                };
                combat_places.insert(
                    position,
                    ((range, bridge), relation_host::FieldNotice::Relation(n)),
                );
            }
            combat_places.extend(death_places);
            combat_places.sort_by_key(|(place, notice)| {
                use inventory::watch::{ItemNotice, Run};
                // At the same visible slot, 0x5dee30 recounts items and
                // recomputes alerts before signalling the weapon change.
                let visible_run = matches!(
                    notice,
                    relation_host::FieldNotice::Inventory(inventory::Notice::Run(Run {
                        notice: Some(ItemNotice::Visible { .. }),
                        ..
                    }))
                );
                (*place, !visible_run)
            });
            self.name_lane
                .extend(combat_places.into_iter().map(|(_, n)| (group::stamp(), n)));
            self.name_lane.extend(
                self.names_watch
                    .notice(
                        notice,
                        &shared.objects,
                        &shared.names,
                        Some(&self.catalogs.creatures),
                        &self.io.commands,
                    )
                    .into_iter()
                    .map(|n| (group::stamp(), relation_host::FieldNotice::Name(n))),
            );
            if let ObjectNotice::CreateHook(guid) = notice {
                if shared.objects.object(*guid).is_some_and(|object| {
                    object.fields.created_as()
                        == Some(benilla_protocol::messages::ObjectType::Player)
                }) {
                    let tag = guild_host::FieldNotice::Tag(*guid);
                    self.name_lane
                        .push((group::stamp(), relation_host::FieldNotice::Guild(tag)));
                    if Some(*guid) == shared.objects.self_guid() {
                        self.name_lane.push((
                            group::stamp(),
                            relation_host::FieldNotice::RecruitmentCascade,
                        ));
                    }
                }
            }
        }
    }

    pub(crate) fn finished_gameobject_plays(&self) -> Vec<ObjectRef> {
        self.shared
            .borrow_mut()
            .gameobject_animations
            .finished_releases()
    }

    pub(crate) fn release_finished_gameobjects(
        &mut self,
        finished: Vec<ObjectRef>,
        bindings: &mut impl WorldHost,
    ) {
        for object in finished {
            for notice in self
                .apply_object_change(Change::FinishedPlay(object), bindings, None)
                .into_iter()
                .flatten()
            {
                self.observe_object_notice(&notice);
                bindings.object_notice(&notice, self.world_ui.as_mut());
            }
        }
        let mut shared = self.shared.borrow_mut();
        let SharedState { group, objects, .. } = &mut *shared;
        self.group_lane.extend(group.take_debts(objects));
    }
}

// PostInit and EndReactivation update this unit's own tokens. OnCharmOrSummonChanged
// updates the held old and new units of both GUID fields on the active player or a member.
fn token_watches(
    notice: &ObjectNotice,
    shared: &SharedState,
    places: &mut Vec<((u16, bool), relation_host::FieldNotice)>,
) {
    let mut update = |guid, index| {
        if shared
            .objects
            .object(guid)
            .is_some_and(|unit| unit.is_unit())
        {
            places.push((
                (index, false),
                relation_host::FieldNotice::UnitTokenUpdate(guid),
            ));
        }
    };
    let (guid, index, notify) = match notice {
        ObjectNotice::CreateHook(guid) | ObjectNotice::ReactivatedEnd(guid) => {
            update(*guid, 0);
            return;
        }
        ObjectNotice::Field {
            guid,
            kind,
            index,
            notify,
            ..
        }
        | ObjectNotice::FieldVisit {
            guid,
            kind,
            index,
            notify,
            ..
        } if *kind == benilla_protocol::messages::ObjectType::Player
            && (6..10).contains(index)
            && notify.first_changed_visit(6..10) == Some(*index)
            && (shared.objects.self_guid() == Some(*guid)
                || shared.group.party_or_raid_member(*guid)) =>
        {
            (*guid, *index, notify)
        }
        _ => return,
    };
    if let Some(player) = shared.objects.object(guid) {
        for (lo, now) in [
            (6, player.fields.unit_charm()),
            (8, player.fields.unit_summon()),
        ] {
            let now = now.unwrap_or(0);
            let word = |at, value| notify.edge(at).map_or(value, |(old, _)| old);
            let old = u64::from(word(lo, now as u32))
                | (u64::from(word(lo + 1, (now >> 32) as u32)) << 32);
            update(old, index);
            update(now, index);
        }
    }
}
