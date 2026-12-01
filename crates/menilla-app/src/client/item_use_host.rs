//! Pinned631 synchronous item use / bind confirm / item targeting host.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    casting_inventory::{
        disarmed_equipment_slot,
        walk::{find_item, ItemSearch},
    },
    inventory,
    item_use::{self, ItemUse, ItemUseRoute},
    query_cache::Ask,
    selection::host::SelectionVm,
    spells::{self, ladder::CastStage, CastCommit},
    ClientHost,
};
use benilla_protocol::messages::{
    ItemInfo, UseItemTarget, BAG_PLAYER_INVENTORY, ITEM_FLAG_CHARTER,
};
use benilla_ui::script::{
    CallTail, ContainerUse, EnchantConfirm, ScriptCall, ScriptValue, UiScript, UseArm, UseFork,
    EQUIPMENT_BAG,
};
use menilla_session::ClientCommand;
use std::time::Instant;

fn from_record(
    guid: Option<u64>,
    bag_index: u8,
    slot: u8,
    entry: u32,
    t: Option<&ItemInfo>,
) -> ItemUse {
    ItemUse {
        guid,
        bag_index,
        slot,
        entry,
        start_quest: t.map_or(0, |t| t.start_quest),
        spell_index: t.and_then(ItemInfo::use_spell_index).unwrap_or(0),
        use_spell: t.and_then(|t| t.use_spell).map(|u| u.spell_id),
        on_object: None,
        is_charter: t.is_some_and(|t| t.flags & ITEM_FLAG_CHARTER != 0),
    }
}
impl ClientHost {
    /// Root dispatches only these recognized calls to this owner. None means a
    /// synchronous completed/no-op call; an OpenItem tail is returned intact.
    pub(super) fn item_use_call(
        &mut self,
        script: &mut UiScript,
        call: &ScriptCall,
    ) -> Option<CallTail> {
        match call {
            ScriptCall::UseContainerItem(call) => self.use_container_here(script, *call),
            ScriptCall::UseInventoryItem {
                slot,
                on_self,
                may_cast,
            } => {
                self.seat_item_requirements(script);
                if !(1..=19).contains(slot) {
                    return None;
                }
                let slot0 = (*slot - 1) as u8;
                let it = {
                    let s = self.shared.borrow();
                    let guid = s
                        .objects
                        .active_player()
                        .and_then(|g| s.objects.object(g))
                        .and_then(|p| {
                            inventory::slot_guid(&p.fields, EQUIPMENT_BAG, slot0, &s.objects)
                        });
                    let entry = guid
                        .and_then(|g| s.objects.object(g))
                        .and_then(|r| r.fields.object_entry())
                        .unwrap_or(0);
                    let record = s
                        .casting_items
                        .template(entry, guid.unwrap_or(0), Ask::Read);
                    from_record(guid, BAG_PLAYER_INVENTORY, slot0, entry, record)
                };
                self.use_item_here(script, it, *on_self, *may_cast, false)
            }
            ScriptCall::Item(benilla_ui::script::ItemCall::BindOnUse { may_cast }) => {
                // Source takes the single cell before even the protected cast
                // gate; doubled acceptance cannot issue a second use.
                let it = self.shared.borrow_mut().item_use.pending_bind.take()?;
                if it.guid.is_some_and(|g| script.item_locked(g)) {
                    return None;
                }
                self.use_item_here(script, it, false, *may_cast, true)
            }
            ScriptCall::PickItem(pick) => {
                let guid = {
                    let s = self.shared.borrow();
                    s.objects
                        .active_player()
                        .and_then(|g| s.objects.object(g))
                        .and_then(|p| {
                            inventory::slot_guid(
                                &p.fields,
                                pick.bag,
                                u8::try_from(pick.slot.saturating_sub(1)).unwrap_or(0),
                                &s.objects,
                            )
                        })
                };
                if let Some(guid) = guid {
                    self.gate_item_target(script, guid, false, pick.may_cast);
                }
                None
            }
            ScriptCall::EnchantConfirm(answer) => {
                let guid = self.shared.borrow().item_use.enchant_confirm?;
                if answer.confirm == EnchantConfirm::Bind {
                    self.gate_item_target(script, guid, true, answer.may_cast);
                } else if answer.may_cast {
                    let pending = {
                        let s = self.shared.borrow();
                        s.objects.object(guid)?;
                        s.spell_state
                            .targeting
                            .pending()
                            .filter(|_| s.spell_state.targeting.wants_item())
                    };
                    if let Some((id, commit, _)) = pending {
                        self.commit_item_target(script, id, commit, guid);
                    }
                }
                None
            }
            _ => None,
        }
    }
    fn use_container_here(
        &mut self,
        script: &mut UiScript,
        call: ContainerUse,
    ) -> Option<CallTail> {
        self.seat_item_requirements(script);
        let ContainerUse {
            bag,
            slot,
            guid,
            arm,
            on_self,
            may_cast,
            ..
        } = call;
        let pos = inventory::wire_pos(bag, slot)?;
        let still = {
            let s = self.shared.borrow();
            s.objects.object(guid).is_some()
                && u8::try_from(slot.saturating_sub(1))
                    .ok()
                    .is_some_and(|slot0| {
                        s.objects
                            .active_player()
                            .and_then(|g| s.objects.object(g))
                            .and_then(|p| inventory::slot_guid(&p.fields, bag, slot0, &s.objects))
                            == Some(guid)
                    })
        };
        if !still {
            return None;
        }
        let fork = match arm {
            UseArm::Withdraw => {
                let _ = self
                    .shared
                    .borrow()
                    .commands
                    .send(ClientCommand::AutoStoreBankItem {
                        bag: pos.0,
                        slot: pos.1,
                    });
                return None;
            }
            UseArm::Deposit => {
                let _ = self
                    .shared
                    .borrow()
                    .commands
                    .send(ClientCommand::AutoBankItem {
                        bag: pos.0,
                        slot: pos.1,
                    });
                return None;
            }
            UseArm::Sell => {
                self.merchant_sell_here(script, guid, 0);
                return None;
            }
            UseArm::Item(fork) => fork,
        };
        if fork == UseFork::Equip {
            return self.auto_equip_item_here(script, bag, slot);
        }
        let (it, has_record) = {
            let s = self.shared.borrow();
            let o = s.objects.object(guid)?;
            let entry = o.fields.object_entry().unwrap_or(0);
            let record = s.casting_items.template(entry, guid, Ask::Read);
            (
                from_record(Some(guid), pos.0, pos.1, entry, record),
                record.is_some(),
            )
        };
        match fork {
            UseFork::Unwrap if has_record => {
                let _ = self.shared.borrow().commands.send(ClientCommand::OpenItem {
                    bag_index: pos.0,
                    slot: pos.1,
                });
                None
            }
            UseFork::WrapPaper => None, // The VM armed the actual wrap payload.
            UseFork::Open if has_record => self.open_item_here(script, guid, pos.0, pos.1),
            UseFork::Quest if has_record => {
                self.use_item_here(script, it, on_self, may_cast, false)
            }
            UseFork::Plain => self.use_item_here(script, it, on_self, may_cast, false),
            UseFork::Read | UseFork::Letter => {
                self.item_text_open_here(script, guid);
                None
            }
            _ => None,
        }
    }
    /// Actual bar entry lookup: worn copies use, carried equipment equips,
    /// finite-charge consumables skip depleted copies in the source walker.
    pub(super) fn use_action_item_here(
        &mut self,
        script: &mut UiScript,
        entry: u32,
        on_self: bool,
        may_cast: bool,
    ) -> Option<CallTail> {
        self.shared.borrow_mut().inventory.capture_vm_locks(script);
        let found = {
            let s = self.shared.borrow();
            let player = s
                .objects
                .active_player()
                .and_then(|g| s.objects.object(g))?;
            let t = s.casting_items.template(entry, 0, Ask::Read)?;
            let (pos, equip) = if t.inventory_type == 0 {
                (
                    find_item(
                        &player.fields,
                        &s.objects,
                        entry,
                        ItemSearch {
                            equipment_only: false,
                            live_charges_only: t.has_finite_charges(),
                        },
                    )?,
                    false,
                )
            } else if let Some(pos) = find_item(
                &player.fields,
                &s.objects,
                entry,
                ItemSearch {
                    equipment_only: true,
                    live_charges_only: false,
                },
            ) {
                (pos, false)
            } else {
                (
                    find_item(&player.fields, &s.objects, entry, ItemSearch::default())?,
                    true,
                )
            };
            (
                from_record(Some(pos.2), pos.0, pos.1, entry, Some(t)),
                equip,
                s.inventory.locked(pos.2),
            )
        };
        let (it, equip, locked) = found;
        if equip {
            let (bag, slot) = item_use::carried_lua_pos(it.bag_index, it.slot)?;
            return self.auto_equip_item_here(script, bag, slot);
        }
        if locked {
            return None;
        }
        self.use_item_here(script, it, on_self, may_cast, false)
    }
    pub(super) fn use_item_here(
        &mut self,
        script: &mut UiScript,
        it: ItemUse,
        on_self: bool,
        may_cast: bool,
        suppress: bool,
    ) -> Option<CallTail> {
        self.seat_item_requirements(script);
        // CGItem::Use's requirements/control gates are below its quest fork.
        if it.start_quest == 0 {
            let exempt = {
                let s = self.shared.borrow();
                self.catalogs
                    .spells
                    .as_ref()
                    .and_then(|sp| {
                        sp.catalog
                            .get(it.use_spell.unwrap_or(0))
                            .zip(s.objects.active_player().and_then(|g| s.objects.object(g)))
                    })
                    .is_some_and(|(d, p)| {
                        spells::usable::exempts_lost_control(
                            &self.catalogs.spells.as_ref().unwrap().catalog,
                            d,
                            &p.fields,
                        )
                    })
            };
            if let Some(key) = script.item_use_refusal(it.entry, it.use_spell.unwrap_or(0), exempt)
            {
                super::host::display_key(script, &self.shared, key);
                return None;
            }
        }
        let (route, equip_refusal, binds) = {
            let s = self.shared.borrow();
            let me = s.objects.active_player();
            let player = me.and_then(|g| s.objects.object(g)).map(|r| &r.fields);
            let record = s
                .casting_items
                .template(it.entry, it.guid.unwrap_or(0), Ask::Read);
            let equippable = record.is_some_and(|r| r.inventory_type != 0);
            let equipped = it
                .guid
                .filter(|_| {
                    equippable && it.use_spell.is_some() && it.start_quest == 0 && !it.is_charter
                })
                .and_then(|g| s.objects.object(g))
                .and_then(|r| item_use::equip_gate_refusal(it, &r.fields, me));
            let hidden =
                player.and_then(|p| disarmed_equipment_slot(p, &s.objects, &s.casting_items));
            let form = player.map_or(0, |p| p.unit_shapeshift_form());
            let form_refuses = self
                .catalogs
                .spells
                .as_ref()
                .is_some_and(|sp| item_use::form_refuses_item(&sp.forms, form, equippable));
            let aura_cancels = |id| {
                self.catalogs
                    .spells
                    .as_ref()
                    .and_then(|sp| sp.catalog.get(id))
                    .zip(player)
                    .is_some_and(|(d, p)| super::actions::toggle::active_action_toggle(id, d, p))
            };
            let binds = it.guid.and_then(|g| s.objects.object(g)).is_some_and(|r| {
                record.is_some_and(|t| t.bonding == 3)
                    && !inventory::items::already_bound(
                        &r.fields,
                        record.map_or(0, |t| t.flags),
                        self.catalogs.inventory.enchants.as_ref(),
                    )
            });
            (
                item_use::item_use_route(it, aura_cancels, hidden, form_refuses),
                equipped,
                binds,
            )
        };
        if let Some(key) = equip_refusal {
            super::host::display_key(script, &self.shared, key);
            return None;
        }
        match route {
            ItemUseRoute::Nothing => {}
            ItemUseRoute::QuestOffer { npc, quest } => {
                let _ = self
                    .shared
                    .borrow()
                    .commands
                    .send(ClientCommand::QuestgiverQuery { npc, quest });
            }
            ItemUseRoute::ShowPetition { item } => {
                let _ = self
                    .shared
                    .borrow()
                    .commands
                    .send(ClientCommand::PetitionShowSignatures { item });
            }
            ItemUseRoute::ToggleCancel(spell_id) => {
                let _ = self
                    .shared
                    .borrow()
                    .commands
                    .send(ClientCommand::CancelAura { spell_id });
            }
            ItemUseRoute::CantUseDisarmed => {
                super::host::display_key(script, &self.shared, "ERR_CANT_USE_DISARMED")
            }
            ItemUseRoute::NoItemsShapeshifted => {
                super::host::display_key(script, &self.shared, "ERR_NO_ITEMS_WHILE_SHAPESHIFTED")
            }
            ItemUseRoute::Cast(_) if binds && !suppress => {
                self.shared.borrow_mut().item_use.pending_bind = Some(it);
                script.fire_event("USE_BIND_CONFIRM", vec![]);
                script.signal_point(self);
            }
            ItemUseRoute::Cast(id) => self.try_item_cast_here(
                script,
                id,
                CastCommit::Item {
                    bag_index: it.bag_index,
                    slot: it.slot,
                    entry: it.entry,
                    guid: it.guid,
                    spell_index: it.spell_index,
                    on_object: it.on_object,
                },
                on_self,
                may_cast,
            ),
        }
        None
    }
    /// Both the unit-frame drop and the model click cast Feed Pet as the player,
    /// then bind the food from the held seat after the attempt's listeners.
    pub(super) fn feed_pet_here(&mut self, script: &mut UiScript, guid: u64, may_cast: bool) {
        let Some(held) = script.cursor_item() else {
            return;
        };
        let (spell_id, food) = {
            let s = self.shared.borrow();
            if guid == 0 || guid != s.pet.guid() {
                return;
            }
            let (Some(pet), Some(me), Some(id)) = (
                s.objects.object(guid),
                s.objects.active_player(),
                s.action_state.learned.feed_pet,
            ) else {
                return;
            };
            if pet.fields.unit_pet_number() == 0
                || pet.fields.unit_created_by() != Some(me)
                || self
                    .catalogs
                    .spells
                    .as_ref()
                    .and_then(|sp| sp.catalog.get(id))
                    .is_none()
            {
                return;
            }
            let Some(food) = s.objects.object(me).and_then(|player| {
                let slot = u8::try_from(held.slot.saturating_sub(1)).unwrap_or(0);
                inventory::slot_guid(&player.fields, held.bag, slot, &s.objects)
            }) else {
                return;
            };
            (id, food)
        };
        self.try_cast_here(script, spell_id, false, may_cast);
        let pending = {
            let s = self.shared.borrow();
            let cursor = &s.spell_state.targeting;
            cursor
                .pending()
                .filter(|(id, _, _)| *id == spell_id && cursor.wants_item())
        };
        if let Some((id, commit, _)) = pending {
            self.commit_item_target(script, id, commit, food);
            script.clear_cursor_payload();
            self.inventory_sync_locks(script);
            script.signal_point(self);
        }
    }

    fn commit_item_target(
        &mut self,
        script: &mut UiScript,
        id: u32,
        commit: CastCommit,
        guid: u64,
    ) {
        let mut mark = self.report_mark();
        {
            let mut s = self.shared.borrow_mut();
            s.spell_state
                .bind_record_target(id, commit, UseItemTarget::Item(guid));
        }
        self.run_cast_stage(
            script,
            Some(CastStage::CursorSend {
                reread_word: false,
                now: Instant::now(),
            }),
            &mut mark,
            true,
        );
    }
    fn gate_item_target(
        &mut self,
        script: &mut UiScript,
        guid: u64,
        confirmed: bool,
        may_cast: bool,
    ) {
        use item_use::bind::{item_bind_verdict, ClickedItem, ItemBind, NewEnchant};
        let verdict = {
            let s = self.shared.borrow();
            if !s.spell_state.targeting.wants_item() {
                return;
            }
            let Some((id, commit, _)) = s.spell_state.targeting.pending() else {
                return;
            };
            let Some(fields) = s.objects.object(guid).map(|r| &r.fields) else {
                return;
            };
            let Some(d) = self
                .catalogs
                .spells
                .as_ref()
                .and_then(|sp| sp.catalog.get(id))
            else {
                return;
            };
            let t = fields
                .object_entry()
                .and_then(|e| s.casting_items.template(e, guid, Ask::Read));
            let enchants = self.catalogs.inventory.enchants.as_ref();
            let item = ClickedItem {
                class: t.map_or(0, |r| r.class),
                subclass: t.map_or(0, |r| r.subclass),
                inventory_type: t.map_or(0, |r| r.inventory_type),
                record_flags: t.map_or(0, |r| r.flags),
                already_bound: inventory::items::already_bound(
                    fields,
                    t.map_or(0, |r| r.flags),
                    enchants,
                ),
                existing_enchant: [0, 1]
                    .map(|slot| inventory::items::live_enchant(fields, slot, enchants)),
            };
            let new = u32::try_from(d.effect_misc_value[0])
                .ok()
                .filter(|&id| enchants.is_some_and(|e| e.has_row(id)))
                .map(|id| NewEnchant {
                    id,
                    binds: inventory::items::binds(id, enchants),
                });
            (id, commit, item_bind_verdict(d, &item, new, confirmed))
        };
        let (id, commit, verdict) = verdict;
        match verdict {
            ItemBind::Bind if may_cast => self.commit_item_target(script, id, commit, guid),
            ItemBind::Bind | ItemBind::Ignore => {}
            ItemBind::Refuse(reason) => {
                let mut mark = self.report_mark();
                let stage = self
                    .with_spell_context(true, |state, ctx, commands| {
                        Some(state.refused_stage(id, reason, None, ctx, false, commands))
                    })
                    .flatten();
                self.run_cast_stage(script, stage, &mut mark, true);
            }
            ItemBind::ConfirmBind => {
                self.shared.borrow_mut().item_use.enchant_confirm = Some(guid);
                script.fire_event("BIND_ENCHANT", vec![]);
                script.signal_point(self);
            }
            ItemBind::ConfirmReplace { existing, new } => {
                self.shared.borrow_mut().item_use.enchant_confirm = Some(guid);
                let name = |id| {
                    self.catalogs
                        .inventory
                        .enchants
                        .as_ref()
                        .and_then(|e| e.name(id))
                        .unwrap_or_default()
                        .to_string()
                };
                script.fire_event(
                    "REPLACE_ENCHANT",
                    vec![
                        ScriptValue::Str(name(existing)),
                        ScriptValue::Str(name(new)),
                    ],
                );
                script.signal_point(self);
            }
        }
    }
}
