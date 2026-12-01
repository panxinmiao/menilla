//! Pinned631 SetInteractNPC/release/dispatch over the canonical NPC GUID cell.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{ClientHost, HostAction};
use benilla_formats::ShapeshiftForm;
use benilla_ui::script::UiScript;
use std::collections::HashMap;

/// Pinned Benilla `form_bars_interaction`: IsShapeShifted (0x60e9f0) excludes stances.
/// A nonzero form with a known row permits interaction when its 0x8 flag is present.
pub(super) fn form_bars_interaction(forms: &HashMap<u32, ShapeshiftForm>, form: u8) -> bool {
    form != 0
        && forms
            .get(&u32::from(form))
            .is_some_and(|row| !row.is_stance() && !row.allows_interaction())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NpcVocal {
    Hello(u64),
    Goodbye(u64),
}

impl super::NativeSession {
    pub(crate) fn may_hear_greeting(
        &self,
        world: &menilla_world::WorldView,
        npc: menilla_world::effects::client::RenderOwner,
        select: bool,
    ) -> bool {
        let state = self.shared.borrow();
        let objects = &state.objects;
        let fields = super::combat_fx_input::melee_fields(objects, Some(world), npc);
        if fields.is_some_and(|fields| fields.unit_is_dead())
            || objects
                .active_player()
                .and_then(|guid| objects.object(guid))
                .is_none_or(|me| me.fields.is_dead_or_ghost())
        {
            return false;
        }
        if !select {
            return true;
        }
        // 0x60c2d0: both reactions use the active mover, including a possessed unit.
        // A fading Entity retains its descriptor but no longer has the source Guid component.
        let live = state.relations(&self.catalogs);
        let Some(mover) = objects.mover().and_then(|guid| live.unit(guid)) else {
            return false;
        };
        let target =
            fields.filter(|_| world.client_actor_entity_for_owner(npc.logical()) == npc.entity);
        target.is_none_or(|fields| {
            live.get()
                .both_at_least_neutral(&mover, &live.unit_of(npc.guid, fields))
        })
    }
}
pub(super) enum FieldEffect {
    LostServices(u64, u32),
    Form(u8),
}
pub(super) fn field_notice(
    n: &menilla_session::world::ObjectNotice,
    objects: &menilla_session::world::ObjectWorld,
) -> Option<((u16, bool), FieldEffect)> {
    use menilla_session::world::ObjectNotice;
    let (guid, index, notify) = match n {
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
        } => (*guid, *index, notify),
        _ => return None,
    };
    let (old, new) = notify.edge(index)?;
    if index == 147 && (old ^ new) & !new & 0x1b != 0 {
        Some((
            (147, false),
            FieldEffect::LostServices(guid, (old ^ new) & !new),
        ))
    } else if index == 138
        && objects.active_player() == Some(guid)
        && (old ^ new) & 0x00ff_0000 != 0
    {
        Some(((138, true), FieldEffect::Form((new >> 16) as u8)))
    } else {
        None
    }
}

impl ClientHost {
    pub(super) fn form_bars_npc_interaction(&self, form: u8) -> bool {
        self.catalogs
            .spells
            .as_ref()
            .is_some_and(|spells| form_bars_interaction(&spells.forms, form))
    }

    /// Register before writing the opener's own cell. A swap closes the first
    /// old holder without goodbye, even when the new GUID is the same.
    pub(super) fn register_interaction_here(&mut self, script: &mut UiScript, guid: u64) {
        let before = self.shared.borrow().interaction_guid;
        if before.is_some() {
            self.dispatch_interaction_here(script);
        }
        let mut s = self.shared.borrow_mut();
        s.interaction_guid = Some(guid);
        if guid != 0 && before != Some(guid) {
            s.actions.push(HostAction::NpcVocal(NpcVocal::Hello(guid)));
        }
    }
    /// Source LatchSteps::release: the caller's close core performs its own
    /// recursive entry when this returns true. No borrow survives its signals.
    pub(super) fn release_interaction_here(
        &mut self,
        _script: &mut UiScript,
        cell: u64,
        goodbye: bool,
    ) -> bool {
        let mut s = self.shared.borrow_mut();
        if s.interaction_guid != Some(cell) {
            return false;
        }
        if goodbye {
            s.actions
                .push(HostAction::NpcVocal(NpcVocal::Goodbye(cell)));
        }
        s.interaction_guid = None;
        true
    }
    /// 0x493310 clears the latch before testing windows in source order.
    /// Gossip, Quest, Taxi, and Trainer precede Merchant in the source window order.
    pub(super) fn dispatch_interaction_here(&mut self, script: &mut UiScript) {
        let Some(guid) = self.shared.borrow_mut().interaction_guid.take() else {
            return;
        };
        let trade = self.shared.borrow().trade.partner_cell() == Some(guid);
        if trade {
            self.trade_close(Some(script), false);
            return;
        }
        let reading = self.shared.borrow().item_text.registered() == Some(guid);
        if reading {
            self.item_text_close(Some(script));
            return;
        }
        let gossip = self.shared.borrow().gossip.npc == Some(guid);
        if gossip {
            self.gossip_close_here(script);
            return;
        }
        let quest = self.shared.borrow().quest_giver.npc == Some(guid);
        if quest {
            self.quest_close_here(script, true);
            return;
        }
        let taxi = self.shared.borrow().taxi.flightmaster() == Some(guid);
        if taxi {
            self.taxi_close_here(script);
            return;
        }
        let trainer = self.shared.borrow().trainer.trainer == Some(guid);
        if trainer {
            self.trainer_close_here(script);
            return;
        }
        let merchant = self.shared.borrow().merchant.vendor == Some(guid);
        if merchant {
            self.merchant_close_here(script);
            return;
        }
        let auction = self.shared.borrow().auction.auctioneer == Some(guid);
        if auction {
            self.auction_close(Some(script));
            return;
        }
        let bank = self.shared.borrow().banker == Some(guid);
        if bank {
            self.bank_close_here(script);
            return;
        }
        if self.shared.borrow().petitions.registrar == Some(guid) {
            self.registrar_close(Some(script));
            return;
        }
        if self.shared.borrow().tabard.vendor == Some(guid) {
            self.tabard_close(Some(script));
            return;
        }
        let mail = self.shared.borrow().mail.guid == Some(guid);
        if mail {
            self.mail_close(Some(script));
            return;
        }
        if self.shared.borrow().stable.npc == Some(guid) {
            self.stable_close(Some(script));
        }
    }
    pub(super) fn release_latch_here(&mut self, script: &mut UiScript, goodbye: bool) {
        let guid = self.shared.borrow().interaction_guid;
        if let Some(guid) = guid {
            if goodbye {
                self.shared
                    .borrow_mut()
                    .actions
                    .push(HostAction::NpcVocal(NpcVocal::Goodbye(guid)));
            }
            self.dispatch_interaction_here(script);
        }
    }
    /// The source frame watchdog uses centres, the original 50/9 yd gate, and
    /// the player's 14 yd override. Item sources are deliberately never leashed.
    pub(super) fn watch_interaction_here(&mut self, script: &mut UiScript) {
        if self.interaction_out_of_range() {
            self.dispatch_interaction_here(script);
        }
    }
    fn interaction_out_of_range(&self) -> bool {
        let s = self.shared.borrow();
        let Some(guid) = s.interaction_guid else {
            return false;
        };
        if benilla_protocol::guid::is_item(guid) {
            return false;
        }
        let Some(me) = s
            .objects
            .active_player()
            .and_then(|g| s.objects.object(g))
            .and_then(|r| r.pose())
        else {
            return false;
        };
        match s.objects.object(guid).and_then(|r| r.pose()) {
            Some(npc) => {
                let distance = me
                    .position
                    .into_iter()
                    .zip(npc.position)
                    .map(|(a, b)| (a - b) * (a - b))
                    .sum::<f32>();
                distance
                    > if benilla_protocol::guid::is_player(guid) {
                        196.0
                    } else {
                        30.864
                    }
            }
            None => true,
        }
    }
    pub(super) fn npc_world_leave_here(&mut self, script: &mut UiScript) {
        self.registrar_close(Some(script));
        self.tabard_close(Some(script));
        self.shared.borrow_mut().petitions.clear_for_transfer();
        self.item_text_leave(Some(script));
        self.mail_world_leave(Some(script));
        self.auction_close(Some(script));
        self.gossip_close_here(script);
        self.shared.borrow_mut().gossip.reset_slots();
        self.quest_close_here(script, true);
        self.taxi_free_map();
        self.taxi_close_here(script);
        self.trainer_close_here(script);
        self.merchant_close_here(script);
        self.stable_close(Some(script));
    }
    pub(super) fn npc_dispatch_without_vm(&mut self) {
        let Some(guid) = self.shared.borrow_mut().interaction_guid.take() else {
            return;
        };
        let trade = self.shared.borrow().trade.partner_cell() == Some(guid);
        if trade {
            self.trade_close(None, false);
            return;
        }
        let reading = self.shared.borrow().item_text.registered() == Some(guid);
        if reading {
            self.item_text_close(None);
            return;
        }
        let gossip = self.shared.borrow().gossip.npc == Some(guid);
        if gossip {
            self.gossip_close_without_vm();
            return;
        }
        let quest = self.shared.borrow().quest_giver.npc == Some(guid);
        if quest {
            self.quest_close_without_vm(true);
            return;
        }
        let taxi = self.shared.borrow().taxi.flightmaster() == Some(guid);
        if taxi {
            self.taxi_close_without_vm();
            return;
        }
        let trainer = self.shared.borrow().trainer.trainer == Some(guid);
        if trainer {
            self.trainer_close_without_vm();
            return;
        }
        let merchant = self.shared.borrow().merchant.vendor == Some(guid);
        if merchant {
            self.merchant_close_without_vm();
            return;
        }
        let auction = self.shared.borrow().auction.auctioneer == Some(guid);
        if auction {
            self.auction_close(None);
            return;
        }
        let bank = self.shared.borrow().banker == Some(guid);
        if bank {
            self.bank_close_without_vm();
            return;
        }
        if self.shared.borrow().petitions.registrar == Some(guid) {
            self.registrar_close(None);
            return;
        }
        if self.shared.borrow().tabard.vendor == Some(guid) {
            self.tabard_close(None);
            return;
        }
        let mail = self.shared.borrow().mail.guid == Some(guid);
        if mail {
            self.mail_close(None);
            return;
        }
        if self.shared.borrow().stable.npc == Some(guid) {
            self.stable_close(None);
        }
    }
    pub(super) fn release_interaction_without_vm(&mut self, cell: u64, goodbye: bool) -> bool {
        let mut s = self.shared.borrow_mut();
        if s.interaction_guid != Some(cell) {
            return false;
        }
        if goodbye {
            s.actions
                .push(HostAction::NpcVocal(NpcVocal::Goodbye(cell)));
        }
        s.interaction_guid = None;
        true
    }
    pub(super) fn gossip_close_without_vm(&mut self) {
        let Some(guid) = self.shared.borrow().gossip.npc else {
            return;
        };
        if self.release_interaction_without_vm(guid, true) {
            self.gossip_close_without_vm();
        }
        self.shared.borrow_mut().gossip.npc = None;
    }
    pub(super) fn npc_world_leave_without_vm(&mut self) {
        self.registrar_close(None);
        self.tabard_close(None);
        self.shared.borrow_mut().petitions.clear_for_transfer();
        self.item_text_leave(None);
        self.mail_world_leave(None);
        self.auction_close(None);
        self.gossip_close_without_vm();
        self.shared.borrow_mut().gossip.reset_slots();
        self.quest_close_without_vm(true);
        self.taxi_free_map();
        self.taxi_close_without_vm();
        self.trainer_close_without_vm();
        self.merchant_close_without_vm();
        self.stable_close(None);
    }
    pub(super) fn watch_interaction_without_vm(&mut self) {
        if self.interaction_out_of_range() {
            self.npc_dispatch_without_vm();
        }
    }
    pub(super) fn npc_died_without_vm(&mut self, guid: u64) {
        let (own, latched, holder) = {
            let s = self.shared.borrow();
            (
                s.objects.active_player() == Some(guid),
                s.interaction_guid == Some(guid),
                s.interaction_guid,
            )
        };
        if own {
            self.select_without_vm(0);
        }
        if own || latched {
            if own {
                if let Some(holder) = holder {
                    self.shared
                        .borrow_mut()
                        .actions
                        .push(HostAction::NpcVocal(NpcVocal::Goodbye(holder)));
                }
            }
            self.npc_dispatch_without_vm();
        }
        if own {
            self.loot_leave_without_vm();
            self.quest_query_death();
            let mut s = self.shared.borrow_mut();
            let me = s.objects.active_player();
            let commands = s.commands.clone();
            s.spell_state.cancel_reaping(
                true,
                true,
                0x1c,
                self.catalogs.spells.as_ref().map(|s| &s.catalog),
                me,
                &commands,
            );
        }
        self.cancel_cast_bound_to_dead_unit(guid, None);
    }
    pub(super) fn register_interaction_without_vm(&mut self, guid: u64) {
        let before = self.shared.borrow().interaction_guid;
        self.npc_dispatch_without_vm();
        let mut s = self.shared.borrow_mut();
        s.interaction_guid = Some(guid);
        if guid != 0 && before != Some(guid) {
            s.actions.push(HostAction::NpcVocal(NpcVocal::Hello(guid)));
        }
    }
    pub(super) fn npc_field_here(&mut self, script: &mut UiScript, effect: FieldEffect) {
        match effect {
            FieldEffect::LostServices(guid, lost) => {
                if lost & 1 != 0 && self.shared.borrow().gossip.npc == Some(guid) {
                    self.gossip_close_here(script);
                }
                if lost & 2 != 0 && self.shared.borrow().quest_giver.npc == Some(guid) {
                    self.quest_close_here(script, false);
                }
                if lost & 8 != 0 && self.shared.borrow().taxi.flightmaster() == Some(guid) {
                    self.taxi_close_here(script);
                }
                if lost & 16 != 0 && self.shared.borrow().trainer.trainer == Some(guid) {
                    self.trainer_close_here(script);
                }
            }
            FieldEffect::Form(form) => {
                if self.form_bars_npc_interaction(form) {
                    self.release_latch_here(script, true);
                }
            }
        }
    }
    pub(super) fn npc_field_without_vm(&mut self, effect: FieldEffect) {
        match effect {
            FieldEffect::LostServices(guid, lost) => {
                let close = lost & 1 != 0 && self.shared.borrow().gossip.npc == Some(guid);
                if close {
                    self.gossip_close_without_vm();
                }
                if lost & 2 != 0 && self.shared.borrow().quest_giver.npc == Some(guid) {
                    self.quest_close_without_vm(false);
                }
                if lost & 8 != 0 && self.shared.borrow().taxi.flightmaster() == Some(guid) {
                    self.taxi_close_without_vm();
                }
                if lost & 16 != 0 && self.shared.borrow().trainer.trainer == Some(guid) {
                    self.trainer_close_without_vm();
                }
            }
            FieldEffect::Form(form) => {
                if self.form_bars_npc_interaction(form) {
                    let latched = self.shared.borrow().interaction_guid;
                    if let Some(guid) = latched {
                        self.shared
                            .borrow_mut()
                            .actions
                            .push(HostAction::NpcVocal(NpcVocal::Goodbye(guid)));
                    }
                    self.npc_dispatch_without_vm();
                }
            }
        }
    }
}
