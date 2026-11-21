//! Pinned Benilla stable rows, callbacks and synchronous verbs for stock PetStableFrame.
//! SPDX-License-Identifier: MIT OR Apache-2.0.

use super::{host::SharedState, query_cache::Ask, ClientCatalogs, ClientHost};
use benilla_protocol::{messages::StabledPet, SessionEvent};
use benilla_ui::script::{
    live::LiveAsk, PetStats, PetStatsNow, RecordAsk, ScriptCall, StableCall, StableIntent,
    StablePetSlot, StableQuery, StableState, StableView, UiScript,
};
use menilla_session::ClientCommand;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct StableOpen {
    pub(super) npc: Option<u64>,
    num_stable_slots: u8,
    pets: Vec<StabledPet>,
    list: u64,
    waits: Vec<(u32, bool)>,
}

impl StableOpen {
    /// World entry clears the remembered data. A plain close clears only the master.
    pub(super) fn reset_world(&mut self) {
        self.npc = None;
        self.num_stable_slots = 0;
        self.pets.clear();
    }

    pub(super) fn free_callbacks(&mut self) {
        self.waits.clear();
    }
}

pub(super) enum Notice {
    List {
        npc: u64,
        slots: u8,
        pets: Vec<StabledPet>,
    },
    Result(u8),
    Creature {
        entry: u32,
        found: bool,
    },
}

impl Notice {
    pub(super) fn from_packet(event: &SessionEvent) -> Option<Self> {
        match event {
            SessionEvent::ListStabledPets {
                npc,
                num_stable_slots,
                pets,
            } => Some(Self::List {
                npc: *npc,
                slots: *num_stable_slots,
                pets: pets.clone(),
            }),
            SessionEvent::StableResult { result } => Some(Self::Result(*result)),
            SessionEvent::CreatureName { entry, name, .. } => Some(Self::Creature {
                entry: *entry,
                found: name.is_some(),
            }),
            _ => None,
        }
    }
}

fn family_of(
    s: &SharedState,
    c: &ClientCatalogs,
    entry: u32,
) -> (Option<String>, Option<String>, Vec<String>) {
    let row = s.names.creature_record(entry);
    let found = row
        .zip(c.pet_families.as_ref())
        .and_then(|(r, (families, foods))| {
            let family = families.get(r.pet_family)?;
            Some((
                families.icon(r.pet_family).map(str::to_owned),
                Some(family.name.clone()),
                foods
                    .for_mask(family.pet_food_mask)
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            ))
        });
    found.unwrap_or_default()
}

fn controlled_pet(s: &SharedState) -> Option<u64> {
    let guid = s.trainer.controlled_pet();
    let player = s.objects.object(s.objects.active_player()?)?;
    // The object packet can clear or replace the token before SMSG_PET_SPELLS.
    // Skip old bar stats while the stock window reads the new token's identity.
    (player.fields.unit_pet_guid() == Some(guid)).then_some(guid)
}

fn view(s: &SharedState, c: &ClientCatalogs) -> StableView {
    let mut slots = [None, None, None];
    let mut next = 1;
    for pet in &s.stable.pets {
        // Packed in packet order, regardless of which actual stable slot was occupied.
        let index = if pet.is_summoned() {
            0
        } else {
            next += 1;
            next - 1
        };
        let Some(slot) = slots.get_mut(index) else {
            continue;
        };
        let (icon, family, diet) = family_of(s, c, pet.creature_entry);
        *slot = Some(StablePetSlot {
            pet_number: pet.pet_number,
            entry: pet.creature_entry,
            display_id: s
                .names
                .creature_record(pet.creature_entry)
                .map(|r| r.display_id),
            icon,
            name: pet.name.clone(),
            level: pet.level,
            family,
            loyalty: c
                .pet_stats
                .as_ref()
                .and_then(|(_, loyalty)| loyalty.name(pet.loyalty))
                .map(str::to_owned),
            diet,
        });
    }
    let pet = controlled_pet(s);
    let live_pet_display = pet
        .and_then(|guid| s.objects.object(guid))
        .and_then(|r| r.fields.object_entry())
        .and_then(|entry| s.names.creature_record(entry))
        .map(|r| r.display_id);
    StableView {
        state: Some(StableState {
            num_stable_slots: u32::from(s.stable.num_stable_slots),
            next_slot_cost: c
                .stable_prices
                .as_ref()
                .and_then(|prices| prices.next_slot_price(s.stable.num_stable_slots))
                .unwrap_or(0),
            slots,
            has_live_pet: pet.is_some(),
        }),
        live_pet_display,
    }
}

/// The live-slot getters PetStable.lua queries alongside the serialized rows.
fn pet_stats(s: &SharedState, c: &ClientCatalogs) -> (bool, PetStats) {
    let Some(pet) = controlled_pet(s).and_then(|guid| s.objects.object(guid)) else {
        return (false, PetStats::default());
    };
    let fields = &pet.fields;
    let (icon, _, food_types) = fields
        .object_entry()
        .map(|entry| family_of(s, c, entry))
        .unwrap_or_default();
    let has_ui = fields.unit_is_pet_or_charm();
    let hunter = has_ui
        && s.objects
            .active_player()
            .and_then(|guid| s.objects.object(guid))
            .is_some_and(|player| (player.fields.unit_bytes_0().unwrap_or(0) >> 8) & 0xff == 3);
    if !hunter {
        return (
            has_ui,
            PetStats {
                icon,
                ..PetStats::default()
            },
        );
    }
    let mut stats = PetStats {
        hunter_pet: true,
        damage_percentage: 100.0,
        training_points: fields.unit_training_points(),
        experience: fields.unit_pet_experience(),
        icon,
        food_types,
        ..PetStats::default()
    };
    if let Some((personalities, loyalty)) = &c.pet_stats {
        stats.loyalty = loyalty
            .name(u32::from(fields.unit_loyalty_level()))
            .map(str::to_owned);
        if let Some(personality) = personalities.for_pet(None) {
            let happiness = personality.happiness(fields.unit_power(4).unwrap_or(0));
            stats.happiness = Some(happiness.bucket);
            stats.damage_percentage = happiness.damage_percentage;
            stats.loyalty_rate = happiness.loyalty_rate;
        }
    }
    (has_ui, stats)
}

impl ClientHost {
    pub(super) fn stable_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|q: &StableQuery| {
            let s = self.shared.borrow();
            (s.stable.list == q.list).then(|| view(&s, &self.catalogs))
        }) || ask.answer(|_: &PetStatsNow| Some(pet_stats(&self.shared.borrow(), &self.catalogs)))
    }

    pub(super) fn stable_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        match call {
            ScriptCall::Stable(StableCall::Close) => self.stable_close(Some(script)),
            ScriptCall::Stable(call) => {
                let s = self.shared.borrow();
                let master = s.stable.npc;
                let (npc, intent) = match *call {
                    StableCall::Close => unreachable!(),
                    StableCall::Request(intent) => {
                        let Some(npc) = master else {
                            return true;
                        };
                        (npc, intent)
                    }
                    StableCall::Drop(intent) => (master.unwrap_or(0), intent),
                    StableCall::Unstable(pet_number) => {
                        let free = s
                            .objects
                            .active_player()
                            .and_then(|guid| s.objects.object(guid))
                            .is_some_and(|me| me.fields.unit_pet_guid().is_none());
                        if !free {
                            return true;
                        }
                        (master.unwrap_or(0), StableIntent::Unstable(pet_number))
                    }
                };
                let command = match intent {
                    StableIntent::Stable => ClientCommand::StablePet { npc },
                    StableIntent::Unstable(pet_number) => {
                        ClientCommand::UnstablePet { npc, pet_number }
                    }
                    StableIntent::Swap(pet_number) => {
                        ClientCommand::StableSwapPet { npc, pet_number }
                    }
                    StableIntent::BuySlot => ClientCommand::BuyStableSlot { npc },
                };
                let _ = s.commands.send(command);
            }
            ScriptCall::RecordAsk(RecordAsk::StableCreature { entry, paperdoll }) => {
                let mut s = self.shared.borrow_mut();
                if *entry != 0 && s.names.creature_record(*entry).is_none() {
                    let guid = s.objects.active_player().unwrap_or(0);
                    s.names
                        .resolve_creature(*entry, guid, Ask::Event(&s.commands));
                    s.stable.waits.push((*entry, *paperdoll));
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn seed_stable_vm(&self, script: &mut UiScript) {
        let s = self.shared.borrow();
        script.stable_listed(s.stable.list, view(&s, &self.catalogs));
    }

    pub(super) fn stable_close(&mut self, script: Option<&mut UiScript>) {
        let Some(npc) = self.shared.borrow().stable.npc else {
            return;
        };
        // Returning from the close event may run the same Lua verb as OnHide.
        self.shared.borrow_mut().stable.npc = None;
        if let Some(script) = script {
            self.release_interaction_here(script, npc, true);
            self.stable_signal(script, "PET_STABLE_CLOSED");
        } else {
            self.release_interaction_without_vm(npc, true);
        }
    }

    pub(super) fn pet_world_enter(&mut self, script: Option<&mut UiScript>) {
        let dropped = {
            let mut s = self.shared.borrow_mut();
            s.attack.pet_guid(0);
            s.trainer.drop_controlled_pet()
        };
        if let Some(script) = script {
            let dropped = script.drop_pet_bar() || dropped;
            script.fire_pet_bar_dropped(dropped);
            script.signal_point(self);
        }
        let s = self.shared.borrow();
        let has_pet = s
            .objects
            .active_player()
            .and_then(|guid| s.objects.object(guid))
            .is_some_and(|player| player.fields.unit_pet_guid().is_some());
        if has_pet {
            let _ = s.commands.send(ClientCommand::RequestPetInfo);
        }
    }

    pub(super) fn stable_world_enter(&mut self, script: &mut UiScript) {
        self.shared.borrow_mut().stable.reset_world();
        self.seed_stable_vm(script);
    }

    pub(super) fn stable_notice(&mut self, mut script: Option<&mut UiScript>, notice: Notice) {
        match notice {
            Notice::List { npc, slots, pets } => {
                if self.shared.borrow().stable.npc != Some(npc) {
                    if let Some(script) = script.as_deref_mut() {
                        self.register_interaction_here(script, npc);
                    } else {
                        self.register_interaction_without_vm(npc);
                    }
                }
                {
                    let mut s = self.shared.borrow_mut();
                    for pet in &pets {
                        if !pet.name.is_empty() {
                            s.names.insert_pet(pet.pet_number, pet.name.clone());
                        }
                    }
                    s.stable.npc = Some(npc);
                    s.stable.num_stable_slots = slots;
                    s.stable.pets = pets;
                    s.stable.list = s.stable.list.wrapping_add(1);
                }
                if let Some(script) = script {
                    self.seed_stable_vm(script);
                    self.stable_signal(script, "PET_STABLE_SHOW");
                }
            }
            Notice::Result(result) => self.stable_result(script, result),
            Notice::Creature { entry, found } => {
                let mut completed = Vec::new();
                self.shared
                    .borrow_mut()
                    .stable
                    .waits
                    .retain(|&(wanted, paperdoll)| {
                        if wanted == entry && found {
                            completed.push(paperdoll);
                        }
                        wanted != entry
                    });
                if let Some(script) = script {
                    for paperdoll in completed {
                        self.stable_signal(
                            script,
                            if paperdoll {
                                "PET_STABLE_UPDATE_PAPERDOLL"
                            } else {
                                "PET_STABLE_UPDATE"
                            },
                        );
                    }
                }
            }
        }
    }

    fn stable_result(&mut self, script: Option<&mut UiScript>, result: u8) {
        use benilla_protocol::messages::stable_result as code;
        if result == code::SUCCESS_BUY_SLOT {
            let mut s = self.shared.borrow_mut();
            s.stable.num_stable_slots = s.stable.num_stable_slots.saturating_add(1);
        }
        match (result, script) {
            (code::SUCCESS_STABLE | code::SUCCESS_UNSTABLE | code::SUCCESS_BUY_SLOT, _) => {
                let s = self.shared.borrow();
                if let Some(npc) = s.stable.npc {
                    let _ = s.commands.send(ClientCommand::ListStabledPets { npc });
                }
            }
            (code::ERR_MONEY, Some(script)) => {
                super::host::display_key(script, &self.shared, "ERR_NOT_ENOUGH_MONEY");
                script.signal_point(self);
            }
            (0x0B, Some(script)) => self.stable_signal(script, "PET_STABLE_UPDATE"),
            _ => {}
        }
    }

    fn stable_signal(&mut self, script: &mut UiScript, event: &'static str) {
        script.fire_event(event, vec![]);
        script.signal_point(self);
    }
}
