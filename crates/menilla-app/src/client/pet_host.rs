//! Active pet bar and book, adapted from pinned ui_pet and ui_pet_book.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    actions::{book, toggle::active_action_toggle},
    cast_fail::{cast_fail_text, Caster, FailArgs},
    combat, host,
    relations::{is_possessed_by, UNIT_FLAG_POSSESSED},
    selection::{
        self,
        host::{SelectionVm, Signalled},
    },
    selection_host::audience,
    ClientHost, SharedState,
};
use benilla_formats::SpellDisplay;
use benilla_protocol::{
    messages::{
        pet_tame_failure_key, PetActionEntry, PetSpells, PET_ACT_COMMAND, PET_ACT_REACTION,
        PET_COMMAND_ATTACK, PET_COMMAND_DISMISS, PET_COMMAND_FOLLOW, PET_COMMAND_STAY,
        PET_REACT_AGGRESSIVE, PET_REACT_DEFENSIVE, PET_REACT_PASSIVE, PET_UNUSABLE_UNIT_FLAGS,
    },
    ObjectFields, OwnerFallback, SessionEvent,
};
use benilla_ui::script::{
    live::LiveAsk, PetActionView, PetBarFlags, PetBarFlagsView, PetBookNow, PetBookState, PetCall,
    PetMenuNow, PetSlot, PetSlots, PetStatsNow, ScriptCall, ScriptValue, SpellSlotView, UiScript,
};
use menilla_session::ClientCommand;
use std::time::{Duration, Instant};

const UNIT_FLAG_PET_RENAME: u32 = 0x10;
const UNIT_FLAG_PET_ABANDON: u32 = 0x20;
const ACTION_MASK: u32 = 0x3FFF_FFFF;

#[derive(Default)]
pub(super) struct PetBar {
    pub(super) spells: PetSpells,
    expires: Option<Instant>,
}

impl PetBar {
    pub(super) fn guid(&self) -> u64 {
        self.spells.pet_guid
    }

    pub(super) fn drop_guid(&mut self) -> bool {
        let dropped = self.guid() != 0;
        self.spells.pet_guid = 0;
        self.expires = None;
        dropped
    }

    pub(super) fn book_for(&self, guid: u64) -> Option<&[PetActionEntry]> {
        (guid != 0 && guid == self.guid()).then_some(self.spells.spells.as_slice())
    }

    fn slot(&self, one_based: u32) -> Option<PetActionEntry> {
        self.spells
            .bar
            .get(one_based.checked_sub(1)? as usize)
            .copied()
    }
}

pub(super) fn handles(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::PetSpells(_)
            | SessionEvent::PetMode(_)
            | SessionEvent::PetActionFeedback { .. }
            | SessionEvent::PetCastFailed { .. }
            | SessionEvent::PetTameFailure { .. }
            | SessionEvent::PetNameInvalid
            | SessionEvent::PetBroken
    )
}

fn player(s: &SharedState) -> Option<&ObjectFields> {
    s.objects
        .active_player()
        .and_then(|guid| s.objects.object(guid))
        .map(|object| &object.fields)
}

fn pet(s: &SharedState) -> Option<&ObjectFields> {
    s.objects
        .object(s.pet.guid())
        .filter(|object| object.is_unit())
        .map(|object| &object.fields)
}

// The scope of 0x4bcf70 is ownership, held units, far sight, the three flag bits and the
// server's disabled bit. A dead pet still paints the bar, with Attack refused separately.
fn usable_pet(s: &SharedState) -> Option<&ObjectFields> {
    let me = s.objects.active_player()?;
    let player = player(s)?;
    let pet = pet(s)?;
    (player.unit_charmed_by().is_none()
        && player
            .player_farsight()
            .is_none_or(|guid| guid == s.pet.guid())
        && pet.unit_owner(OwnerFallback::SummonedBy) == Some(me)
        && pet.unit_flags() & PET_UNUSABLE_UNIT_FLAGS == 0
        && !s.pet.spells.bar_disabled())
    .then_some(pet)
}

fn possessing(s: &SharedState) -> bool {
    player(s).and_then(ObjectFields::player_farsight) == Some(s.pet.guid())
        && is_possessed_by(pet(s), s.objects.active_player())
}

fn active_aura(id: u32, spell: &SpellDisplay, pet: Option<&ObjectFields>) -> bool {
    pet.is_some_and(|fields| active_action_toggle(id, spell, fields))
}

fn token(entry: PetActionEntry) -> Option<(&'static str, &'static str)> {
    match (entry.kind(), entry.action()) {
        (PET_ACT_COMMAND, PET_COMMAND_STAY) => Some(("PET_ACTION_WAIT", "PET_WAIT_TEXTURE")),
        (PET_ACT_COMMAND, PET_COMMAND_FOLLOW) => Some(("PET_ACTION_FOLLOW", "PET_FOLLOW_TEXTURE")),
        (PET_ACT_COMMAND, PET_COMMAND_ATTACK) => Some(("PET_ACTION_ATTACK", "PET_ATTACK_TEXTURE")),
        (PET_ACT_COMMAND, PET_COMMAND_DISMISS) => {
            Some(("PET_ACTION_DISMISS", "PET_DISMISS_TEXTURE"))
        }
        (PET_ACT_REACTION, PET_REACT_PASSIVE) => Some(("PET_MODE_PASSIVE", "PET_PASSIVE_TEXTURE")),
        (PET_ACT_REACTION, PET_REACT_DEFENSIVE) => {
            Some(("PET_MODE_DEFENSIVE", "PET_DEFENSIVE_TEXTURE"))
        }
        (PET_ACT_REACTION, PET_REACT_AGGRESSIVE) => {
            Some(("PET_MODE_AGGRESSIVE", "PET_AGGRESSIVE_TEXTURE"))
        }
        _ => None,
    }
}

impl ClientHost {
    fn pet_slot(&self, s: &SharedState, index: usize) -> Option<PetActionView> {
        let bar = &s.pet.spells;
        let entry = *bar.bar.get(index).filter(|_| bar.pet_guid != 0)?;
        let action = entry.action();
        if let Some((name, texture)) = token(entry) {
            let attacks = entry.kind() == PET_ACT_COMMAND
                && action == PET_COMMAND_ATTACK
                && s.attack.pet_latch.up();
            let active = match entry.kind() {
                PET_ACT_COMMAND => bar.command_state() == action || attacks,
                _ if bar.bar_disabled() => action == PET_REACT_PASSIVE,
                _ => bar.react_state() == action,
            };
            return Some(PetActionView {
                packed: entry.packed,
                name: Some(name.into()),
                texture: Some(texture.into()),
                is_token: true,
                active,
                attack_active: attacks,
                ..Default::default()
            });
        }
        let mut view = PetActionView {
            packed: entry.packed,
            ..Default::default()
        };
        if let Some(spell) = entry.is_spell().then(|| self.pet_spell(action)).flatten() {
            view.spell_id = Some(action);
            view.name = Some(spell.name.clone());
            view.subtext = spell.rank.clone();
            view.texture = if active_aura(action, spell, pet(s)) {
                spell.active_icon.clone()
            } else {
                spell.icon.clone()
            };
            view.passive = spell.passive;
            view.autocast_allowed = entry.autocast_allowed();
            view.autocast_enabled = entry.autocast_on();
        }
        Some(view)
    }

    fn pet_spell(&self, id: u32) -> Option<&SpellDisplay> {
        self.catalogs.spells.as_ref()?.catalog.get(id)
    }

    fn pet_book_view(&self, s: &SharedState) -> PetBookState {
        let pet = pet(s);
        let token = player(s).and_then(ObjectFields::unit_class).map(|class| {
            self.catalogs
                .classes
                .pet_name_token(u32::from(class))
                .into()
        });
        let mut slots: Vec<_> = s
            .pet
            .spells
            .spells
            .iter()
            .filter_map(|&entry| {
                let id = entry.action();
                let spell = self.pet_spell(id).filter(|d| d.in_pet_book())?;
                let current = active_aura(id, spell, pet);
                Some(SpellSlotView {
                    spell_id: id,
                    name: spell.name.clone(),
                    rank: spell.rank.clone(),
                    texture: spell.icon.clone(),
                    passive: spell.passive,
                    current,
                    cooldown: None,
                    autocast: Some((entry.autocast_allowed(), entry.autocast_on())),
                    packed: entry.packed,
                    bar_texture: current.then(|| spell.active_icon.clone()),
                })
            })
            .collect();
        book::sort_book(&mut slots, |slot| {
            let level = self.pet_spell(slot.spell_id).map_or(0, |d| d.spell_level);
            book::spell_sort_key_of(&slot.name, slot.rank.as_deref(), level)
        });
        PetBookState { token, slots }
    }

    pub(super) fn pet_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        let s = self.shared.borrow();
        ask.answer(|_: &PetBarFlags| {
            let now = Instant::now();
            let remaining_ms = s.pet.expires.map(|expires| {
                if expires >= now {
                    expires.duration_since(now).as_millis() as i64
                } else {
                    -(now.duration_since(expires).as_millis() as i64)
                }
            });
            Some(PetBarFlagsView {
                has_bar: s.pet.guid() != 0,
                actions_usable: usable_pet(&s).is_some(),
                pickup_allowed: pet(&s)
                    .is_some_and(|fields| fields.unit_flags() & UNIT_FLAG_POSSESSED == 0),
                remaining_ms,
            })
        }) || ask.answer(|q: &PetSlot| Some(self.pet_slot(&s, q.0)))
            || ask.answer(|_: &PetSlots| {
                Some(
                    (0..s.pet.spells.bar.len())
                        .map_while(|i| self.pet_slot(&s, i))
                        .collect(),
                )
            })
            || ask.answer(|_: &PetStatsNow| {
                // PetStable pairs GetPetIcon() with UnitCreatureFamily("pet"). Let the
                // stable use its saved row while the summon descriptor and bar disagree.
                let fields = pet(&s).filter(|_| {
                    s.stable.npc.is_none() || super::stable_host::controlled_pet(&s).is_some()
                });
                Some(super::stable_host::pet_stats(&s, &self.catalogs, fields))
            })
            || ask.answer(|_: &PetMenuNow| {
                let flags = pet(&s)
                    .filter(|fields| fields.unit_summoned_by() == s.objects.active_player())
                    .map_or(0, ObjectFields::unit_flags);
                Some((
                    flags & UNIT_FLAG_PET_ABANDON != 0,
                    flags & UNIT_FLAG_PET_RENAME != 0,
                ))
            })
            || ask.answer(|_: &PetBookNow| Some(self.pet_book_view(&s)))
    }

    fn pet_signal(&mut self, script: &mut UiScript, event: &str, args: Vec<ScriptValue>) {
        script.fire_event(event, args);
        script.signal_point(self);
    }

    pub(super) fn pet_event(&mut self, mut script: Option<&mut UiScript>, event: SessionEvent) {
        match event {
            SessionEvent::PetSpells(spells) => {
                let (changed, closes) = {
                    let mut s = self.shared.borrow_mut();
                    let guid = spells.pet_guid;
                    let changed = s.pet.guid() != guid;
                    s.attack.pet_guid(guid);
                    s.pet.expires = (guid != 0 && spells.duration_ms != 0).then(|| {
                        Instant::now() + Duration::from_millis(u64::from(spells.duration_ms))
                    });
                    s.pet.spells = if guid == 0 {
                        PetSpells::default()
                    } else {
                        *spells
                    };
                    let closes = changed
                        && pet(&s).is_some_and(|fields| {
                            fields
                                .object_type_mask()
                                .is_some_and(|mask| mask & 0x10 != 0)
                                || fields.unit_pet_number() != 0
                                    && player(&s).is_some_and(|p| {
                                        p.unit_pet_guid() == Some(guid) && p.unit_class() == Some(3)
                                    })
                        });
                    (changed, closes)
                };
                if let Some(script) = script.as_deref_mut() {
                    script.set_pet_book(self.pet_book_view(&self.shared.borrow()));
                    self.pet_signal(script, "SPELLS_CHANGED", vec![]);
                    script.derive_macro_bindings(|_, b| b.follows_the_pet_book());
                    if changed {
                        self.pet_signal(
                            script,
                            "UNIT_PET",
                            vec![ScriptValue::Str("player".into())],
                        );
                    }
                }
                self.trainer_pet_refresh(script.as_deref_mut(), changed);
                if let Some(script) = script {
                    if closes {
                        self.pet_signal(script, "PET_UI_CLOSE", vec![]);
                    }
                    self.pet_signal(script, "PET_BAR_UPDATE", vec![]);
                }
            }
            SessionEvent::PetMode(mode) => {
                let matches = {
                    let mut s = self.shared.borrow_mut();
                    if s.pet.guid() == mode.pet_guid {
                        s.pet.spells.state = mode.state;
                        true
                    } else {
                        false
                    }
                };
                if let Some(script) = script.filter(|_| matches) {
                    self.pet_signal(script, "PET_BAR_UPDATE", vec![]);
                }
            }
            SessionEvent::PetCastFailed {
                spell_id,
                reason: Some(reason),
            } => {
                let Some(script) = script else { return };
                let args = FailArgs {
                    focus: self.catalogs.spell_focus.as_ref(),
                    areas: Some(&self.catalogs.areas),
                    mechanics: self.catalogs.spell_mechanics.as_ref(),
                    forms: self.catalogs.spells.as_ref().map(|s| &s.forms),
                    ..Default::default()
                };
                if let Some(line) = cast_fail_text(
                    Caster::Pet,
                    reason,
                    self.pet_spell(spell_id),
                    args,
                    &|key| script.lua().globals().get::<String>(key).ok(),
                )
                .filter(|line| !line.text.is_empty())
                {
                    self.pet_signal(
                        script,
                        "UI_ERROR_MESSAGE",
                        vec![ScriptValue::Str(line.text)],
                    );
                }
            }
            SessionEvent::PetTameFailure { reason } => {
                let Some(script) = script else { return };
                let get = |key| {
                    script
                        .lua()
                        .globals()
                        .get::<String>(key)
                        .unwrap_or_default()
                };
                let template = get("ERR_TAME_FAILED");
                if !template.is_empty() {
                    let text = template.replacen("%s", &get(pet_tame_failure_key(reason)), 1);
                    self.pet_signal(script, "UI_ERROR_MESSAGE", vec![ScriptValue::Str(text)]);
                }
            }
            other => {
                let key = match other {
                    SessionEvent::PetActionFeedback { reason: 1 } => "ERR_PET_SPELL_DEAD",
                    SessionEvent::PetActionFeedback { reason: 2 } => "ERR_NO_ATTACK_TARGET",
                    SessionEvent::PetActionFeedback { reason: 3 } => "ERR_INVALID_ATTACK_TARGET",
                    SessionEvent::PetActionFeedback { reason: 4 } => "ERR_PET_SPELL_NOPATH",
                    SessionEvent::PetNameInvalid => "ERR_INVALID_PETNAME",
                    SessionEvent::PetBroken => "ERR_PET_BROKEN",
                    _ => return,
                };
                if let Some(script) = script {
                    host::display_key(script, &self.shared, key);
                    script.signal_point(self);
                }
            }
        }
    }

    pub(super) fn pet_call(&mut self, script: &mut UiScript, call: &ScriptCall) -> bool {
        match call {
            ScriptCall::PetAction(slot) => {
                let entry = self.shared.borrow().pet.slot(*slot);
                if let Some(entry) = entry {
                    self.pet_press(script, entry, None);
                }
            }
            ScriptCall::PetOrder(packed) => {
                self.pet_press(script, PetActionEntry::from(*packed), None)
            }
            ScriptCall::CastPetSpell { spell_id, on_self } => {
                self.pet_book_cast(script, *spell_id, *on_self)
            }
            ScriptCall::Pet(verb) => self.pet_verb(script, verb),
            _ => return false,
        }
        true
    }

    fn pet_press(&mut self, script: &mut UiScript, entry: PetActionEntry, passed: Option<u64>) {
        let id = entry.action();
        let (pet_guid, mut target_guid) = {
            let mut s = self.shared.borrow_mut();
            let Some(fields) = usable_pet(&s) else { return };
            let pet_guid = s.pet.guid();
            let target = passed.or(s.selection.guid);
            if entry.is_spell() {
                let Some(spell) = self.pet_spell(id) else {
                    return;
                };
                if active_aura(id, spell, Some(fields)) {
                    let _ = s.commands.send(ClientCommand::PetCancelAura {
                        pet_guid,
                        spell_id: id,
                    });
                    return;
                }
                // 0x4bd378 transfers the press and its target to TryCast before the bar's GCD.
                if spell.allows_client_targeting() || possessing(&s) {
                    drop(s);
                    self.pet_cast_here(script, id, pet_guid, target.filter(|&guid| guid != 0));
                    return;
                }
                let super::spells::SpellState {
                    pet_cooldowns,
                    modifiers,
                    ..
                } = &mut s.spell_state;
                pet_cooldowns.start_gcd(id, spell, Instant::now(), modifiers);
            }
            (pet_guid, target.unwrap_or(0))
        };
        if entry.is_spell() {
            self.replay_cooldowns(script, None);
        }
        let repaint = match entry.kind() {
            PET_ACT_COMMAND if id == PET_COMMAND_ATTACK => {
                let Some(target) = self.pet_attack_pick(script, pet_guid, passed) else {
                    return;
                };
                target_guid = target;
                let mut s = self.shared.borrow_mut();
                if s.pet.guid() != pet_guid {
                    return;
                }
                let latch = possessing(&s);
                if latch {
                    s.attack.pet_latch.0 = Some(pet_guid);
                }
                latch
            }
            PET_ACT_COMMAND if id <= PET_COMMAND_FOLLOW => {
                let mut s = self.shared.borrow_mut();
                s.pet.spells.state = (s.pet.spells.state & 0x0800_00FF) | (id << 8);
                true
            }
            PET_ACT_REACTION => {
                let mut s = self.shared.borrow_mut();
                s.pet.spells.state = (s.pet.spells.state & 0xFFFF_FF00) | id;
                true
            }
            _ => false,
        };
        if repaint {
            self.pet_signal(script, "PET_BAR_UPDATE", vec![]);
        }
        let s = self.shared.borrow();
        if s.pet.guid() == pet_guid {
            let _ = s.commands.send(ClientCommand::PetAction {
                pet_guid,
                packed: entry.packed,
                target_guid,
            });
        }
    }

    // 0x6e51de validates StartAttack with the unit caster, then the bar's Attack
    // dispatcher validates the selected target again at 0x4bd40d.
    pub(super) fn pet_cast_attack_tail(&mut self, script: &mut UiScript, caster: u64, guid: u64) {
        let Some(target) = self.pet_attack_pick(script, caster, Some(guid)) else {
            return;
        };
        if self.shared.borrow().pet.guid() == caster {
            let attack = PET_COMMAND_ATTACK | (u32::from(PET_ACT_COMMAND) << 24);
            self.pet_press(script, PetActionEntry::from(attack), Some(target));
        }
    }

    pub(super) fn pet_attack_pick(
        &mut self,
        script: &mut UiScript,
        caster: u64,
        passed: Option<u64>,
    ) -> Option<u64> {
        let refusal = {
            let s = self.shared.borrow();
            let actor = s.objects.object(caster).filter(|object| object.is_unit());
            combat::actor_refusal(
                actor.map(|object| &object.fields),
                s.objects.active_player(),
            )
        };
        if let Some(key) = refusal {
            host::display_key(script, &self.shared, key);
            script.signal_point(self);
            return None;
        }
        let mut at = Signalled::capture(self);
        let debt = self.selection_step(true, |c, history, _, now, range, projection| {
            c.pick_for_attack(passed, true, now, history, range, projection)
        });
        self.finish_casts(script);
        selection::host::settle(self, script, &mut at, debt);
        let result = {
            let s = self.shared.borrow();
            selection::settle_attack(&s.selection, &audience(&s, &self.catalogs))
        };
        match result {
            Ok(target) => target,
            Err(key) => {
                host::display_key(script, &self.shared, key);
                script.signal_point(self);
                None
            }
        }
    }

    fn pet_book_cast(&mut self, script: &mut UiScript, id: u32, on_self: bool) {
        let mut mark = self.report_mark();
        let (pet_guid, target_guid, stopped) = {
            let mut s = self.shared.borrow_mut();
            let pet_guid = s.pet.guid();
            if pet_guid == 0 {
                return;
            }
            if self
                .pet_spell(id)
                .is_some_and(|spell| active_aura(id, spell, pet(&s)))
            {
                let _ = s.commands.send(ClientCommand::PetCancelAura {
                    pet_guid,
                    spell_id: id,
                });
                return;
            }
            let target = if on_self {
                s.objects.active_player()
            } else {
                None
            };
            let target_guid = target.or(s.selection.guid).unwrap_or(0);
            let stopped = if s.spell_state.targeting.spell() == Some(id) {
                let commands = s.commands.clone();
                s.spell_state.stop_targeting(&commands)
            } else {
                false
            };
            (pet_guid, target_guid, stopped)
        };
        if stopped {
            self.flush_spell_since(script, &mut mark);
        }
        let s = self.shared.borrow();
        if s.pet.guid() == pet_guid {
            let packed = 0x0100_0000 | (id & 0xFFFF);
            let _ = s.commands.send(ClientCommand::PetAction {
                pet_guid,
                packed,
                target_guid,
            });
        }
    }

    fn pet_verb(&mut self, script: &mut UiScript, verb: &PetCall) {
        let mut s = self.shared.borrow_mut();
        let pet_guid = s.pet.guid();
        let command = match verb {
            PetCall::ToggleAutocast(slot) => {
                let Some(entry) = s.pet.slot(*slot).filter(|entry| entry.autocast_allowed()) else {
                    return;
                };
                if usable_pet(&s).is_none() {
                    return;
                }
                let flipped = entry.with_autocast(!entry.autocast_on());
                let position = slot - 1;
                s.pet.spells.bar[position as usize] = flipped;
                if flipped.kind() == 1 {
                    if let Some(word) = s
                        .pet
                        .spells
                        .spells
                        .iter_mut()
                        .rev()
                        .find(|w| w.packed & ACTION_MASK == flipped.packed & ACTION_MASK)
                    {
                        *word = flipped;
                    }
                }
                ClientCommand::PetSetAction {
                    pet_guid,
                    entries: vec![(position, flipped.packed)],
                }
            }
            PetCall::SetActions(entries) => {
                if usable_pet(&s).is_none()
                    || !(1..=2).contains(&entries.len())
                    || entries
                        .iter()
                        .any(|&(position, _)| position as usize >= s.pet.spells.bar.len())
                {
                    return;
                }
                for &(position, packed) in entries {
                    s.pet.spells.bar[position as usize] = PetActionEntry::from(packed);
                }
                ClientCommand::PetSetAction {
                    pet_guid,
                    entries: entries.clone(),
                }
            }
            PetCall::SpellAutocast(id) => {
                if usable_pet(&s).is_none() {
                    return;
                }
                let Some(word) = s
                    .pet
                    .spells
                    .spells
                    .iter_mut()
                    .find(|word| word.action() == *id && word.autocast_allowed())
                else {
                    return;
                };
                let enabled = !word.autocast_on();
                *word = word.with_autocast(enabled);
                let action = word.packed & ACTION_MASK;
                for slot in &mut s.pet.spells.bar {
                    if slot.packed & ACTION_MASK == action {
                        *slot = slot.with_autocast(enabled);
                    }
                }
                ClientCommand::PetSpellAutocast {
                    pet_guid,
                    spell_id: *id,
                    enabled,
                }
            }
            PetCall::StopAttack => {
                let Some(pet_guid) = s.attack.pet_latch.0.take() else {
                    return;
                };
                let _ = s.commands.send(ClientCommand::PetStopAttack { pet_guid });
                drop(s);
                self.pet_signal(script, "PET_BAR_UPDATE", vec![]);
                return;
            }
            PetCall::Abandon => {
                if pet_guid == 0 {
                    return;
                }
                let _ = s.commands.send(ClientCommand::PetAbandon { pet_guid });
                if let Some(npc) = s.stable.npc {
                    let _ = s.commands.send(ClientCommand::ListStabledPets { npc });
                }
                return;
            }
            PetCall::Rename(name) => {
                let refusal = match pet(&s) {
                    None => Some("ERR_NO_PET"),
                    Some(fields) if fields.unit_summoned_by() != s.objects.active_player() => {
                        Some("ERR_NOTYOURPET")
                    }
                    Some(fields) if fields.unit_flags() & UNIT_FLAG_PET_RENAME == 0 => {
                        Some("ERR_PET_NOT_RENAMEABLE")
                    }
                    _ if name.as_deref().is_none_or(str::is_empty) => Some("ERR_NULL_PETNAME"),
                    _ => None,
                };
                if let Some(key) = refusal {
                    drop(s);
                    host::display_key(script, &self.shared, key);
                    script.signal_point(self);
                    return;
                }
                let mut name = name.clone().unwrap_or_default();
                if name.len() > 79 {
                    let mut end = 79;
                    while !name.is_char_boundary(end) {
                        end -= 1;
                    }
                    name.truncate(end);
                }
                ClientCommand::PetRename { pet_guid, name }
            }
        };
        let _ = s.commands.send(command);
    }
}

#[cfg(test)]
mod tests;
