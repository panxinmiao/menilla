//! Spell handler state halves, applied at each actual packet before its reports.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::actions::Spells;
use super::*;
use benilla_protocol::{OwnerFallback, SessionEvent};
use crossbeam_channel::Sender;
use menilla_session::{world::ObjectWorld, ClientCommand};
use std::time::Instant;
impl SpellState {
    /// Book mutation belongs to Actions; this owner seeds the same packet's
    /// cooldown blocks and never keeps another known-spell set.
    pub(crate) fn finish_trade_skill_go(
        &mut self,
        spell_id: u32,
        spell: &benilla_formats::SpellDisplay,
        player: Option<&benilla_protocol::ObjectFields>,
        now: Instant,
    ) {
        self.player_spell_cooldown(spell_id, spell, player, now);
        self.cooldowns.sweep_at_go(&mut self.pet_cooldowns, now);
    }

    fn player_spell_cooldown(
        &mut self,
        spell_id: u32,
        spell: &benilla_formats::SpellDisplay,
        player: Option<&benilla_protocol::ObjectFields>,
        now: Instant,
    ) {
        let ranged = if spell.ranged_speed_cooldown() {
            player.and_then(|f| f.unit_ranged_attack_time()).unwrap_or(0)
        } else {
            0
        };
        self.cooldowns.start_spell(spell_id, spell, ranged, now, Some(&self.modifiers));
    }

    pub(crate) fn event(
        &mut self,
        event: &SessionEvent,
        objects: &ObjectWorld,
        spells: Option<&Spells>,
        items: Option<&super::super::casting_inventory::CastingInventory>,
        commands: &Sender<ClientCommand>,
        now: Instant,
        watch_trade_skill: bool,
        precast_resolves: &dyn Fn(u64, u32) -> bool,
    ) -> bool {
        let me = objects.self_guid();
        let player = me.and_then(|g| objects.object(g)).map(|o| &o.fields);
        let def = |id| spells.and_then(|s| s.catalog.get(id));
        match event {
            SessionEvent::Connected { .. } => self.connected(),
            SessionEvent::SpellBook { cooldowns, .. } => {
                let pad = CategoryPad::for_list(false, player);
                for cd in cooldowns {
                    // Source cached read only; the item's first slot naming this
                    // spell supplies its authored cooldown/category base.
                    let block = items
                        .and_then(|items| {
                            items.template(
                                u32::from(cd.item_id),
                                0,
                                super::super::query_cache::Ask::Read,
                            )
                        })
                        .and_then(|item| {
                            item.spells
                                .iter()
                                .find(|b| b.spell_id == u32::from(cd.spell_id))
                        });
                    self.cooldowns.seed_initial(
                        cd,
                        def(u32::from(cd.spell_id)),
                        block,
                        &self.modifiers,
                        pad,
                        now,
                    );
                }
            }
            SessionEvent::SpellModifier {
                flat,
                mask_bit,
                op,
                value,
            } => self.modifiers.set(*flat, *mask_bit, *op, *value),
            SessionEvent::SpellStart {
                caster,
                spell_id,
                cast_flags,
                cast_time_ms,
                ..
            } => {
                let Some(d) = def(*spell_id) else { return true };
                if !objects.object(*caster).is_some_and(|o| o.is_unit()) {
                    return true;
                }
                if me == Some(*caster) && *cast_time_ms > 0 && !d.ranged_slot() {
                    self.emit(SpellEffect::Bar(CastBarEdge::Start {
                        spell_id: *spell_id,
                        cast_time_ms: *cast_time_ms,
                    }));
                }
                let starts = if me == Some(*caster) {
                    self.pending.record_spell() != *spell_id
                } else {
                    cast_flags & 1 == 0
                };
                if starts && precast_resolves(*caster, *spell_id) {
                    self.set_precast(*caster, *spell_id, Some(d));
                }
            }
            SessionEvent::SpellGo {
                caster,
                spell_id,
                target,
                item_caster,
                cast_flags,
                unit_caster,
                ..
            } => {
                let Some(d) = def(*spell_id) else { return true };
                self.end_precast_tail(
                    *caster,
                    Some(*spell_id),
                    d.test_attributes_and_flags(u32::from(*cast_flags)),
                );
                self.emit(SpellEffect::Go {
                    caster: *caster,
                    spell_id: *spell_id,
                    target: *target,
                });
                // The source counts and sends a profession recast after the go's visual
                // legs but before the go installs its cooldowns (0x6e81e7).
                if watch_trade_skill
                    && me == Some(*caster)
                    && caster == unit_caster
                    && item_caster.is_none()
                    && cast_flags & 0x41 == 0
                {
                    self.emit(SpellEffect::TradeSkillGo { spell_id: *spell_id, at: now });
                    return true;
                }
                let mut pended = false;
                if me == Some(*caster) {
                    if let Some(item) = *item_caster {
                        if let Some(entry) = objects
                            .object(item)
                            // Source 0x6e8425 asks TYPEMASK_ITEM, including bags.
                            // object_type() classifies world updates only: actual
                            // item/container masks 3 and 7 read Object there.
                            .filter(|o| o.fields.is_item())
                            .and_then(|o| o.fields.object_entry())
                            .filter(|e| *e != 0)
                        {
                            let record = items.and_then(|items| {
                                items.template(
                                    entry,
                                    item,
                                    super::super::query_cache::Ask::Event(commands),
                                )
                            });
                            if let Some(record) = record {
                                if let Some(block) =
                                    record.spells.iter().find(|b| b.spell_id == *spell_id)
                                {
                                    let block = benilla_protocol::messages::ItemUseSpell {
                                        spell_id: *spell_id,
                                        cooldown_ms: block.cooldown_ms,
                                        category: block.category,
                                        category_cooldown_ms: block.category_cooldown_ms,
                                    };
                                    self.cooldowns.start_item(entry, &block, Some(d), now);
                                } else {
                                    self.cooldowns.flush_item_leg();
                                }
                            } else {
                                self.cooldowns.pend_item(
                                    entry,
                                    *spell_id,
                                    now,
                                    d.cooldown_on_event(),
                                );
                                if let Some(items) = items {
                                    items.wait_for(entry,super::super::casting_inventory::InventoryWait::ItemCooldown);
                                }
                                pended = true;
                            }
                        }
                    } else {
                        self.player_spell_cooldown(*spell_id, d, player, now);
                    }
                }
                if !pended
                    && objects
                        .object(*caster)
                        .and_then(|o| o.fields.unit_owner(OwnerFallback::SummonedBy))
                        == me
                    && me.is_some()
                {
                    self.pet_cooldowns
                        .start_spell(*spell_id, d, 0, now, Some(&self.modifiers));
                }
                if !pended {
                    self.cooldowns.sweep_at_go(&mut self.pet_cooldowns, now);
                }
            }
            SessionEvent::CastResult {
                spell_id,
                success,
                reason,
                arg,
            } => {
                if !success && *reason == Some(0x61) && menilla_assets::trace::enabled_for("combat")
                {
                    menilla_assets::trace::line(
                        "combat",
                        &format!(
                            "server_cast_in_progress spell={spell_id} slot={:?}",
                            self.slot()
                        ),
                    );
                }
                if !success {
                    if *reason == Some(0x3c)
                        && *arg == Some(0)
                        && def(*spell_id).is_some_and(|d| {
                            self.cooldowns.has_on_hold_record(*spell_id, 0, d.category)
                        })
                    {
                        self.cooldowns.clear_spell(*spell_id);
                    }
                    if let Some(g) = me {
                        self.end_precast(g, Some(*spell_id));
                    }
                    if *reason != Some(0x17) {
                        if self.auto_repeat.0 == Some(*spell_id) {
                            self.cancel_repeat_on(me, commands);
                        }
                        self.cooldowns.clear_gcd(*spell_id, now);
                        self.report_line(*spell_id, reason.unwrap_or(0), *arg);
                        // A server refusal's tail must run after its report's
                        // listeners. The host owns this staged continuation.
                        self.emit(SpellEffect::ServerRefusalTail {
                            spell_id: *spell_id,
                            reason: reason.unwrap_or(0),
                            arg: *arg,
                        });
                        return true;
                    }
                }
                self.finish_result(*spell_id, *success, *reason, def(*spell_id), commands);
            }
            SessionEvent::InventoryFailure { item_guid, .. } => {
                // The item verdict also ends its matching cast (0x5e3a45–0x5e3ab3).
                // EQUIP_ERR_NONE carries an item GUID even when it displays no line.
                if *item_guid != 0
                    && super::inflight::inflight_item(&self.pending, &self.queued, &self.targeting)
                        == Some(*item_guid)
                {
                    if let Some(player) = objects.active_player() {
                        self.cancel_reaping(
                            true, false, 0x17, spells.map(|s| &s.catalog), Some(player), commands,
                        );
                    }
                }
            }
            SessionEvent::SpellFailedOther { caster, spell_id } => {
                if objects.object(*caster).is_some() {
                    self.end_precast(*caster, Some(*spell_id));
                }
            }
            SessionEvent::SpellDelayed { caster, delay_ms } => {
                if me == Some(*caster) {
                    self.emit(SpellEffect::Bar(CastBarEdge::Delayed {
                        delay_ms: *delay_ms,
                    }));
                }
            }
            SessionEvent::CancelAutoRepeat => self.cancel_repeat_on(me, commands),
            SessionEvent::SpellCooldowns { caster, cooldowns } => {
                let pet = me != Some(*caster);
                if !pet || self.pet_guid != 0 && self.pet_guid == *caster {
                    let pad = CategoryPad::for_list(pet, player);
                    let cds = if pet {
                        &mut self.pet_cooldowns
                    } else {
                        &mut self.cooldowns
                    };
                    cds.apply_spell_cooldowns(
                        cooldowns.iter().map(|(id, ms)| (*id, *ms, def(*id))),
                        &self.modifiers,
                        pad,
                        now,
                    );
                }
            }
            SessionEvent::CooldownEvent { spell_id, caster }
            | SessionEvent::ClearCooldown { spell_id, caster } => {
                let pet_guid = self.pet_guid;
                let cds = if *caster == pet_guid {
                    &mut self.pet_cooldowns
                } else {
                    &mut self.cooldowns
                };
                if matches!(event, SessionEvent::CooldownEvent { .. }) {
                    cds.cooldown_event(*spell_id, now)
                } else {
                    cds.clear_spell(*spell_id)
                }
            }
            SessionEvent::CooldownCheat { caster } => {
                if me == Some(*caster) {
                    self.cooldowns.wipe()
                } else if self.pet_guid != 0 && self.pet_guid == *caster {
                    self.pet_cooldowns.wipe()
                }
            }
            SessionEvent::ItemCooldown {
                item_guid,
                spell_id,
            } => {
                if let Some(entry) = objects
                    .object(*item_guid)
                    .and_then(|o| o.fields.object_entry())
                {
                    self.cooldowns
                        .apply_wire_item_cooldown(entry, *spell_id, now);
                } else {
                    self.cooldowns.flush_item_leg();
                }
            }
            SessionEvent::ChannelStart {
                spell_id,
                duration_ms,
            } => {
                self.channel.start(*spell_id, *duration_ms, now);
                self.emit(SpellEffect::Bar(CastBarEdge::ChannelStart {
                    spell_id: *spell_id,
                    duration_ms: *duration_ms,
                }));
            }
            SessionEvent::ChannelUpdate { remaining_ms } => {
                self.channel.update(*remaining_ms, now);
                self.emit(SpellEffect::Bar(CastBarEdge::ChannelUpdate {
                    remaining_ms: *remaining_ms,
                }));
            }
            SessionEvent::PetSpells(pet) => {
                self.pet_guid = pet.pet_guid;
                self.pet_cooldowns.clear_silent();
                if pet.pet_guid != 0 {
                    let pad = CategoryPad::for_list(true, player);
                    for cooldown in &pet.cooldowns {
                        self.pet_cooldowns.seed_pet(
                            cooldown, def(cooldown.spell_id), &self.modifiers, pad, now,
                        );
                    }
                }
                return false;
            }
            _ => return false,
        }
        true
    }
    /// Resume the result after the refusal line and its original cancel tail.
    pub(crate) fn finish_result(
        &mut self,
        id: u32,
        success: bool,
        reason: Option<u8>,
        def: Option<&benilla_formats::SpellDisplay>,
        commands: &Sender<ClientCommand>,
    ) {
        if !success && reason != Some(0x3c) && def.is_some_and(|d| d.cooldown_on_event()) {
            self.cooldowns.clear_spell(id);
        }
        self.queued.clear_save_if(id);
        let slot = self.slot();
        let holds = slot.map(Inflight::spell_id) == Some(id);
        if holds {
            self.cancel(false, false, 0x1c, commands);
        } else if success && slot.is_none() {
            self.emit(SpellEffect::Bar(CastBarEdge::Stop));
        }
        if holds {
            if let Some(next) = def.map(|d| d.modal_next_spell).filter(|n| *n != 0) {
                if Some(next) == self.auto_repeat.0 {
                    self.pending.fill_record();
                    self.pending.fill_record_spell(next);
                } else {
                    self.emit(SpellEffect::Chain(next));
                }
            }
        }
    }
}
