//! Pinned ui_trainer packet-place window, state pass and synchronous stock calls.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    casting_inventory::InventoryWait, host::SharedState, inventory::records::token_printf,
    query_cache::Ask, spell_facts::ActualFacts, spells, tutorial, ClientCatalogs, ClientHost,
    NativeSession,
};
use benilla_formats::{Chain, SpellDisplay, TokenContext};
use benilla_protocol::{
    messages::{trainer_spell_state, TrainerSpell, PLAYER_SKILL_SLOTS},
    SessionEvent,
};
use benilla_ui::script::{
    live::LiveAsk, ItemCallback, RecordAsk, ScriptCall, TrainerCall, TrainerServiceQuery, UiScript,
};
use menilla_session::{
    world::{ObjectNotice, ObjectWorld},
    ClientCommand,
};
use std::{collections::BTreeSet, sync::Arc};

mod law;
mod model;
mod reeval;
use law::ServiceText;
use model::ReqBooks;
use reeval::{PetView, PlayerView, SkillSlot};

const TRAINER_TYPE_MOUNT: u32 = 1;
const TRAINER_TYPE_TRADESKILL: u32 = 2;
const TRAINER_TYPE_PET: u32 = 3;

/// The stock TRAINER_SHOW script loads this package through UIParentLoadAddOn.
/// Read the built-in TOC and its files from the same selected patch chain.
pub(super) fn register_stock_addon(script: &mut UiScript, chain: Arc<Chain>) {
    const ADDON: &str = "Blizzard_TrainerUI";
    const TOC: &str = "Interface/AddOns/Blizzard_TrainerUI/Blizzard_TrainerUI.toc";
    let Ok(bytes) = chain.read(TOC) else {
        return;
    };
    let toc = benilla_ui::toc::Toc::parse(&benilla_ui::source::decode(&bytes));
    let locale = chain.locale().index();
    let info = benilla_ui::script::AddOnInfo {
        name: ADDON.to_owned(),
        title: toc.metadata_value(ADDON, "Title", locale),
        notes: toc.metadata_value(ADDON, "Notes", locale),
        url: None,
        claims_secure: toc.secure(),
        signature_ok: toc.secure(),
        installed_revision: toc.revision(),
        security: benilla_ui::script::AddonSecurity::Insecure,
        corrupt: false,
        new_version: false,
        default_state: toc.default_state(),
        load_on_demand: toc.load_on_demand(),
        dependencies: toc.dependencies().into_iter().map(str::to_owned).collect(),
        optional_dependencies: toc
            .optional_dependencies()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        load_with: toc.load_with().into_iter().map(str::to_owned).collect(),
        dependents: Vec::new(),
        directives: toc.metadata(ADDON, locale),
        files: toc.files.clone(),
        saved_variables: toc
            .saved_variables()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        saved_variables_per_character: toc
            .saved_variables_per_character()
            .into_iter()
            .map(str::to_owned)
            .collect(),
        hidden: false,
        enabled: true,
        saved_enabled: true,
        loaded: false,
        interface: toc.interface_version(),
        chain: true,
    };
    script.set_addon_chain_reader(Box::new(move |name| chain.read(name).ok()));
    script.register_addons(vec![info], None, None, None);
}

#[derive(Default)]
pub(super) struct TrainerOpen {
    pub(super) trainer: Option<u64>,
    listed: Option<u64>,
    asked: u64,
    list: u64,
    services: Vec<TrainerSpell>,
    trainer_type: u32,
    greeting: String,
    known_key: Vec<bool>,
    pet_book: Option<(u64, BTreeSet<u32>)>,
}

impl TrainerOpen {
    pub(super) fn reset_world(&mut self) {
        self.trainer = None;
        self.listed = None;
        self.services.clear();
        self.known_key.clear();
        self.greeting.clear();
    }

    pub(super) fn clear_session(&mut self) {
        *self = Self {
            asked: self.asked,
            list: self.list,
            ..Default::default()
        };
    }

    fn store_list(&mut self, guid: u64, kind: u32, services: Vec<TrainerSpell>, greeting: String) {
        self.trainer = Some(guid);
        self.listed = Some(guid);
        self.list = self.list.wrapping_add(1);
        self.trainer_type = kind;
        self.greeting = greeting;
        self.known_key = services
            .iter()
            .map(|w| kind == TRAINER_TYPE_MOUNT && w.state == trainer_spell_state::GRAY)
            .collect();
        self.services = services;
    }
}

pub(super) fn handles(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::TrainerList { .. }
            | SessionEvent::TrainerBuySucceeded { .. }
            | SessionEvent::TrainerBuyFailed { .. }
    )
}

pub(super) fn state_passes(event: &SessionEvent, has_player: impl FnOnce() -> bool) -> usize {
    match event {
        SessionEvent::SpellSuperceded { .. } => 1 + usize::from(has_player()),
        SessionEvent::SpellLearned { .. }
        | SessionEvent::SpellRemoved { .. }
        | SessionEvent::SpellModifier { .. } => 1,
        _ => 0,
    }
}

pub(super) fn field_passes(
    notice: &ObjectNotice,
    objects: &ObjectWorld,
) -> Option<((u16, bool), usize)> {
    use benilla_protocol::field::{
        FIELD_PLAYER_FIELD_COINAGE, FIELD_PLAYER_SKILL_INFO_1_1, FIELD_UNIT_LEVEL,
    };
    let (guid, index, notify) = match notice {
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
    let skill = (FIELD_PLAYER_SKILL_INFO_1_1
        ..FIELD_PLAYER_SKILL_INFO_1_1 + 3 * PLAYER_SKILL_SLOTS as u16)
        .contains(&index);
    if (!matches!(index, FIELD_UNIT_LEVEL | FIELD_PLAYER_FIELD_COINAGE) && !skill)
        || objects.active_player() != Some(guid)
    {
        return None;
    }
    let (old, new) = notify.edge(index)?;
    let place = (index, index != FIELD_UNIT_LEVEL);
    let count = match index {
        FIELD_UNIT_LEVEL | FIELD_PLAYER_FIELD_COINAGE => usize::from(old != new),
        _ => {
            let low = old as u16 != new as u16;
            let high = old >> 16 != new >> 16;
            match (index - FIELD_PLAYER_SKILL_INFO_1_1) % 3 {
                1 => usize::from(low) + usize::from(high), // value and maximum
                2 => usize::from(high),                    // permanent bonus only
                _ => 0,
            }
        }
    };
    (count != 0).then_some((place, count))
}

fn active_fields(shared: &SharedState) -> Option<&benilla_protocol::ObjectFields> {
    shared
        .objects
        .object(shared.objects.active_player()?)
        .map(|player| &player.fields)
}

fn active_pet<'a>(
    shared: &'a SharedState,
    fields: Option<&benilla_protocol::ObjectFields>,
) -> Option<(&'a benilla_protocol::ObjectFields, BTreeSet<u32>)> {
    let guid = fields?.unit_summon()?;
    let pet = shared.objects.object(guid)?;
    let known = shared
        .trainer
        .pet_book
        .as_ref()
        .filter(|(owner, _)| *owner == guid)
        .map_or_else(BTreeSet::new, |(_, spells)| spells.clone());
    Some((&pet.fields, known))
}

fn player_view(shared: &SharedState) -> PlayerView {
    let fields = active_fields(shared);
    PlayerView {
        known: shared.action_state.book.spells.clone(),
        level: fields.and_then(|fields| fields.unit_level()).unwrap_or(0),
        skills: fields
            .into_iter()
            .flat_map(|fields| (0..PLAYER_SKILL_SLOTS).filter_map(|i| fields.player_skill(i)))
            .map(|slot| SkillSlot {
                skill_id: u32::from(slot.skill_id),
                step: u32::from(slot.step),
                value_plus_perm: if slot.value == 0 {
                    0
                } else {
                    i32::from(slot.value) + i32::from(slot.perm_bonus)
                },
            })
            .collect(),
        pet: active_pet(shared, fields).map(|(pet, known)| PetView {
            level: pet.unit_level().unwrap_or(0),
            known,
        }),
    }
}

fn resolve<R>(
    shared: &SharedState,
    catalogs: &ClientCatalogs,
    use_records: impl FnOnce(
        &super::actions::Spells,
        &benilla_formats::SkillLineCatalog,
        &ReqBooks<'_>,
        &ServiceText<'_, '_>,
    ) -> R,
) -> Option<R> {
    let sp = catalogs.spells.as_ref()?;
    let lines = catalogs.skill_lines.as_ref()?;
    let fields = active_fields(shared);
    let pet = active_pet(shared, fields);
    let skill_slots: Option<Vec<_>> = fields.map(|fields| {
        (0..PLAYER_SKILL_SLOTS)
            .filter_map(|i| fields.player_skill(i))
            .collect()
    });
    let books = ReqBooks {
        player: &shared.action_state.book.spells,
        pet: pet.as_ref().map(|(_, book)| book),
        race_class: fields.map_or((0, 0), |f| {
            (f.unit_race().unwrap_or(0), f.unit_class().unwrap_or(0))
        }),
        skills: skill_slots.as_deref(),
    };
    let actual = ActualFacts::from_state(shared);
    let pet_caster = fields
        .and_then(|f| f.unit_pet_guid())
        .and_then(|guid| shared.objects.object(guid))
        .map(|pet| &pet.fields);
    let home = shared
        .inventory
        .home_bind
        .and_then(|id| catalogs.inventory.areas.as_ref()?.resolve(id as i32));
    let player_level = |display: &SpellDisplay| actual.level(catalogs, display);
    let pet_level = |display: &SpellDisplay| {
        spells::level::player_spell_level(
            pet_caster,
            Some(lines),
            Some(&sp.catalog),
            display,
            &|id| shared.casting_items.template(id, 0, Ask::Read),
        )
    };
    let cost = |fields: Option<&benilla_protocol::ObjectFields>,
                level: &dyn Fn(&SpellDisplay) -> u32,
                display: &SpellDisplay| {
        fields.map_or(-1, |fields| {
            spells::power::power_cost_at(
                display,
                fields,
                spells::SpellLevel::Player(level),
                &shared.spell_state.modifiers,
            )
        })
    };
    let per_second = |level: &dyn Fn(&SpellDisplay) -> u32, display: &SpellDisplay| {
        spells::power::per_second_cost(display, spells::SpellLevel::Player(level))
    };
    let player_cost = |display: &SpellDisplay| cost(fields, &player_level, display);
    let player_per_second = |display: &SpellDisplay| per_second(&player_level, display);
    let pet_cost = |display: &SpellDisplay| cost(pet_caster, &pet_level, display);
    let pet_per_second = |display: &SpellDisplay| per_second(&pet_level, display);
    let player_gender = || fields.and_then(|f| f.unit_gender()).unwrap_or(0);
    let pet_gender = || pet_caster.and_then(|f| f.unit_gender()).unwrap_or(0);
    let common = TokenContext {
        durations: &sp.durations,
        radii: &sp.radii,
        ranges: Some(&sp.ranges),
        lookup: &|id| sp.catalog.get(id),
        level: &player_level,
        mods: Some(&shared.spell_state.modifiers),
        power_cost: &player_cost,
        power_per_second: &player_per_second,
        unmodified_points: false,
        gender: &player_gender,
        home_area: &|| home,
        global: &|_| None,
        printf: &token_printf,
    };
    let pet_context = TokenContext {
        level: &pet_level,
        power_cost: &pet_cost,
        power_per_second: &pet_per_second,
        gender: &pet_gender,
        ..common
    };
    Some(use_records(
        sp,
        lines,
        &books,
        &ServiceText {
            player: &common,
            pet: &pet_context,
        },
    ))
}

impl ClientHost {
    pub(super) fn trainer_talk(&mut self, script: &mut UiScript, trainer: u64) {
        self.shared.borrow_mut().trainer.asked = trainer;
        self.trainer_close_here(script);
        let _ = self
            .shared
            .borrow()
            .commands
            .send(ClientCommand::TrainerList { trainer });
    }

    pub(super) fn trainer_close_here(&mut self, script: &mut UiScript) {
        if self.shared.borrow().trainer.trainer.is_none() {
            return;
        }
        // The close event reads the old rows. The stock OnHide may close again
        // before the latch release and row clearing.
        script.fire_event("TRAINER_CLOSED", vec![]);
        script.signal_point(self);
        let trainer = self.shared.borrow().trainer.trainer;
        if let Some(trainer) = trainer {
            if self.release_interaction_here(script, trainer, true) {
                self.trainer_close_here(script);
            }
        }
        self.shared.borrow_mut().trainer.trainer = None;
        script.set_trainer(None);
    }

    pub(super) fn trainer_close_without_vm(&mut self) {
        let trainer = self.shared.borrow_mut().trainer.trainer.take();
        if let Some(trainer) = trainer {
            self.release_interaction_without_vm(trainer, true);
        }
    }

    pub(super) fn trainer_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        if let ScriptCall::RecordAsk(RecordAsk::Item {
            entry,
            owner,
            callback: ItemCallback::Trainer,
        }) = *call
        {
            let shared = self.shared.borrow();
            if shared
                .casting_items
                .template(entry, owner, Ask::Event(&shared.commands))
                .is_none()
            {
                shared.casting_items.wait_for(entry, InventoryWait::Trainer);
            }
            return true;
        }
        let ScriptCall::Trainer(call) = *call else {
            return false;
        };
        match call {
            TrainerCall::Buy { trainer, spell_id } => {
                let _ = self
                    .shared
                    .borrow()
                    .commands
                    .send(ClientCommand::TrainerBuySpell { trainer, spell_id });
            }
            TrainerCall::OpenOwn => {
                let me = self.shared.borrow().objects.active_player();
                if let Some(me) = me {
                    self.trainer_talk(script, me);
                }
            }
            TrainerCall::Close => self.trainer_close_here(script),
        }
        true
    }

    pub(super) fn trainer_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|query: &TrainerServiceQuery| {
            let shared = self.shared.borrow();
            let open = &shared.trainer;
            let wire = open
                .services
                .get(query.service)
                .filter(|_| open.list == query.list)?;
            resolve(&shared, &self.catalogs, |spells, lines, books, text| {
                model::live_service(
                    wire,
                    open.trainer_type,
                    &spells.catalog,
                    Some(lines),
                    books,
                    self.catalogs.item_displays.as_ref(),
                    &shared.casting_items,
                    Ask::Read,
                    text,
                )
            })
        })
    }

    fn trainer_snapshot(&mut self, script: &mut UiScript, list_reset: bool) -> bool {
        let shared = self.shared.borrow();
        let open = &shared.trainer;
        let kind = open.trainer_type;
        let view = resolve(&shared, &self.catalogs, |spells, lines, books, text| {
            let lua = script.lua();
            model::snapshot(
                open,
                &spells.catalog,
                Some(lines),
                books,
                self.catalogs.item_displays.as_ref(),
                &shared.casting_items,
                Ask::Read,
                text,
                benilla_ui::strings::Strings::Vm(lua),
            )
        });
        if let Some(guid) = open.trainer {
            if let Some(trainer) = shared.objects.object(guid) {
                let _ = shared.names.resolve_unit(
                    guid,
                    Some(&trainer.fields),
                    Ask::Event(&shared.commands),
                );
            }
        }
        drop(shared);
        let Some(view) = view else { return false };
        if list_reset {
            script.reset_trainer_list_state(kind);
        }
        script.set_trainer(view);
        true
    }

    pub(super) fn trainer_pass(&mut self, script: Option<&mut UiScript>) {
        {
            let mut shared = self.shared.borrow_mut();
            if shared.trainer.trainer.is_none() {
                return;
            }
            let (Some(spells), Some(lines)) = (&self.catalogs.spells, &self.catalogs.skill_lines)
            else {
                return;
            };
            let player = player_view(&shared);
            let open = &mut shared.trainer;
            reeval::re_derive_all(
                &mut open.services,
                open.trainer_type,
                &spells.catalog,
                lines,
                &player,
            );
            if open.trainer_type == TRAINER_TYPE_MOUNT {
                for (marked, row) in open.known_key.iter_mut().zip(&open.services) {
                    *marked |= row.state == trainer_spell_state::GRAY;
                }
            }
        }
        if let Some(script) = script {
            if self.trainer_snapshot(script, false) {
                script.fire_event("TRAINER_UPDATE", vec![]);
                script.signal_point(self);
            }
        }
    }

    pub(super) fn trainer_seed_reload(&mut self, script: &mut UiScript) {
        if self.shared.borrow().trainer.trainer.is_some() {
            self.trainer_snapshot(script, true);
        }
    }

    pub(super) fn trainer_event(&mut self, mut script: Option<&mut UiScript>, event: SessionEvent) {
        match event {
            SessionEvent::TrainerList {
                trainer,
                trainer_type,
                services,
                greeting,
            } => {
                let (allowed, already_open, own) = {
                    let shared = self.shared.borrow();
                    (
                        shared.trainer.asked == trainer
                            || shared.gossip.npc.unwrap_or(0) == trainer,
                        shared.trainer.trainer == Some(trainer),
                        shared.objects.self_guid() == Some(trainer),
                    )
                };
                if !allowed {
                    log::debug!("ui_trainer: unrequested list from {trainer:#x}");
                    return;
                }
                if trainer == 0 {
                    if let Some(script) = script.as_mut() {
                        self.trainer_close_here(script);
                    } else {
                        self.trainer_close_without_vm();
                    }
                } else if !already_open {
                    self.shared.borrow_mut().tutorials.acknowledge(if own {
                        tutorial::id::LEARNING_TALENTS
                    } else {
                        tutorial::id::TRAINERS
                    });
                    if let Some(script) = script.as_mut() {
                        self.register_interaction_here(script, trainer);
                    } else {
                        self.register_interaction_without_vm(trainer);
                    }
                }
                self.shared.borrow_mut().trainer.store_list(
                    trainer,
                    trainer_type,
                    services,
                    greeting,
                );
                if let Some(script) = script {
                    if self.trainer_snapshot(script, true) {
                        script.fire_event("TRAINER_SHOW", vec![]);
                        script.signal_point(self);
                    }
                }
            }
            SessionEvent::TrainerBuySucceeded { trainer, spell_id } => {
                log::debug!("ui_trainer: {trainer:#x} taught {spell_id}")
            }
            SessionEvent::TrainerBuyFailed { error, .. } => log::info!(
                "ui_trainer: {} (code {error})",
                model::train_error_log_line(error)
            ),
            _ => unreachable!("only trainer packets enter this lane"),
        }
    }

    pub(super) fn trainer_pet_book(
        &mut self,
        script: Option<&mut UiScript>,
        pet: &benilla_protocol::messages::PetSpells,
    ) {
        let (changed, trainer) = {
            let mut shared = self.shared.borrow_mut();
            let before = shared
                .trainer
                .pet_book
                .as_ref()
                .map_or(0, |(guid, _)| *guid);
            shared.trainer.pet_book = (pet.pet_guid != 0).then(|| {
                (
                    pet.pet_guid,
                    pet.spells
                        .iter()
                        .filter(|entry| entry.is_spell())
                        .map(|entry| entry.action())
                        .collect(),
                )
            });
            let trainer = shared
                .trainer
                .trainer
                .filter(|_| shared.trainer.trainer_type == TRAINER_TYPE_PET);
            (before != pet.pet_guid, trainer)
        };
        if changed {
            if let Some(trainer) = trainer {
                if let Some(script) = script {
                    self.trainer_talk(script, trainer);
                } else {
                    self.shared.borrow_mut().trainer.asked = trainer;
                    self.trainer_close_without_vm();
                    let _ = self
                        .shared
                        .borrow()
                        .commands
                        .send(ClientCommand::TrainerList { trainer });
                }
                return;
            }
        }
        self.trainer_pass(script);
    }
}

impl NativeSession {
    pub(super) fn trainer_state_passes(&mut self, count: usize) {
        for _ in 0..count {
            if let Some(ui) = &mut self.world_ui {
                ui.script
                    .host_out(|script| ui.host.trainer_pass(Some(script)));
            } else {
                ClientHost::new(self.shared.clone(), self.catalogs.clone()).trainer_pass(None);
            }
        }
    }
}
