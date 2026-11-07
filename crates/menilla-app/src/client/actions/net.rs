//! Pinned631 book packet mutations and ordered notification debts.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use benilla_formats::{LearnAnnouncement, SkillLineCatalog};
use benilla_protocol::{ObjectFields, SessionEvent};
use benilla_ui::script::{MacroBinding, ScriptValue};
use crossbeam_channel::Sender;
use menilla_session::ClientCommand;

fn line(spell_id: u32, spells: Option<&Spells>) -> Option<ActionDebt> {
    let display = spells?.catalog.get(spell_id)?;
    let (key, arg) = match display.learn_announcement()? {
        LearnAnnouncement::Spell => ("ERR_LEARN_SPELL_S", display.ranked_name()),
        LearnAnnouncement::Ability => ("ERR_LEARN_ABILITY_S", display.ranked_name()),
        LearnAnnouncement::Recipe => ("ERR_LEARN_RECIPE_S", display.name.clone()),
    };
    Some(ActionDebt::Line { key, arg })
}
fn entered(
    actions: &mut Actions,
    id: u32,
    replaces: Option<u32>,
    player: Option<&ObjectFields>,
    spells: Option<&Spells>,
    lines: Option<&SkillLineCatalog>,
    message: Option<ActionDebt>,
    out: &mut Vec<ActionDebt>,
) {
    let Some(player) = player else {
        if replaces.is_none() {
            actions.book.initial.push(id);
        } else {
            out.extend(message);
        }
        return;
    };
    let Some(spells) = spells else { return };
    if spells
        .catalog
        .get(id)
        .is_some_and(|d| d.effects[0] == benilla_formats::SPELL_EFFECT_LANGUAGE)
    {
        out.push(signal("LANGUAGE_LIST_CHANGED"));
    }
    if let Some(edits) = &mut actions.book.form_edits {
        edits.push(forms::FormEdit::Learned {
            spell_id: id,
            replaces,
        });
    }
    if forms::form_learned(&mut actions.book.forms, id, replaces, &spells.catalog) {
        out.push(signal("UPDATE_SHAPESHIFT_FORMS"));
    }
    out.extend(message);
    let order = book::book_order(
        &actions.book.spells,
        &spells.catalog,
        lines,
        player.unit_race().unwrap_or(0),
        player.unit_class().unwrap_or(0),
    );
    if let Some(tab) = book::tab_flash_index(
        id,
        &order.tab_lines,
        spells,
        lines,
        player.unit_race().unwrap_or(0),
        player.unit_class().unwrap_or(0),
    ) {
        out.push(signal("SPELLS_CHANGED"));
        out.push(ActionDebt::Signal {
            event: "LEARNED_SPELL_IN_TAB",
            args: vec![ScriptValue::Int(tab)],
        });
        out.push(ActionDebt::Tutorial(super::super::tutorial::id::SPELLBOOK));
    }
}
fn left(
    actions: &mut Actions,
    id: u32,
    was_known: bool,
    unlists: bool,
    player: Option<&ObjectFields>,
    spells: Option<&Spells>,
    out: &mut Vec<ActionDebt>,
) {
    if !was_known || player.is_none() {
        return;
    }
    if unlists {
        if let Some(edits) = &mut actions.book.form_edits {
            edits.push(forms::FormEdit::Unlearned { spell_id: id });
        }
        if forms::form_unlearned(&mut actions.book.forms, id) {
            out.push(signal("UPDATE_SHAPESHIFT_FORMS"));
        }
    }
    if spells
        .and_then(|s| s.catalog.get(id))
        .is_some_and(|d| d.in_spellbook())
    {
        out.push(signal("SPELLS_CHANGED"));
    }
}

/// Original spell-book and action-table handlers; cooldown entries in a SpellBook
/// packet belong to the same packet's cast-history owner and are not consumed here.
#[allow(clippy::too_many_arguments)]
pub(crate) fn event(
    actions: &mut Actions,
    event: &SessionEvent,
    spells: Option<&Spells>,
    lines: Option<&SkillLineCatalog>,
    player: Option<&ObjectFields>,
    macros: Option<&HashMap<u32, MacroBinding>>,
    items: &mut dyn FnMut(u32) -> Option<u32>,
    commands: &Sender<ClientCommand>,
) -> Option<Vec<ActionDebt>> {
    let mut out = Vec::new();
    match event {
        SessionEvent::Connected { .. } => actions.game_entry(),
        SessionEvent::SpellBook { spell_ids, .. } => {
            actions.learned.book_reset();
            for &id in spell_ids {
                actions.learned.registered(id, spells);
                actions.learned.learned(id, spells);
            }
            actions.book.openers.clear();
            actions.book.dispels.clear();
            actions.book.stuck_spell = None;
            for &id in spell_ids {
                register_in_book(id, spells, &mut actions.book);
            }
            actions.book.spells.clear();
            actions.book.profession_order.clear();
            actions.book.craft_order.clear();
            actions.book.effect_slots = Default::default();
            actions.book.initial.clone_from(spell_ids);
            for &id in spell_ids {
                actions.book.spells.insert(id);
                list_learn(id, &mut actions.book, spells);
            }
            if actions.slots.staged_unloaded() {
                normalize_ranks(
                    &mut actions.slots,
                    &actions.book.spells,
                    lines,
                    commands,
                    &mut out,
                );
            }
        }
        SessionEvent::ActionButtons { buttons } => {
            actions.slots.stage(buttons.iter().copied());
            normalize_ranks(
                &mut actions.slots,
                &actions.book.spells,
                lines,
                commands,
                &mut out,
            );
        }
        SessionEvent::SpellLearned { spell_id: id } => {
            let id = *id;
            actions.book.spells.insert(id);
            list_learn(id, &mut actions.book, spells);
            register_in_book(id, spells, &mut actions.book);
            actions.learned.registered(id, spells);
            if let Some(spells) = spells {
                actions.reactive.learned(id, &spells.catalog);
            }
            actions.learned.learned(id, spells);
            entered(
                actions,
                id,
                None,
                player,
                spells,
                lines,
                line(id, spells),
                &mut out,
            );
        }
        SessionEvent::SpellRemoved { spell_id: id } => {
            let id = *id;
            let was = actions.book.has(id);
            actions.book.spells.remove(&id);
            list_unlearn(id, &mut actions.book);
            unlist_opener(id, &mut actions.book);
            if let Some(d) = spells
                .and_then(|s| s.catalog.get(id))
                .filter(|d| d.announces_unlearn())
            {
                out.push(ActionDebt::Line {
                    key: "ERR_SPELL_UNLEARNED_S",
                    arg: d.name.clone(),
                });
            }
            actions.learned.unregistered(id);
            left(actions, id, was, true, player, spells, &mut out);
            if spells.is_some_and(|s| s.catalog.get(id).is_some()) {
                super::slots::clear_spell(
                    &mut actions.slots,
                    id,
                    macros,
                    items,
                    commands,
                    &mut out,
                );
            }
        }
        SessionEvent::SpellSuperceded {
            old_spell_id: old,
            new_spell_id: new,
        } => {
            let (old, new) = (*old, *new);
            // The source replaces the VM's macro cache before the player's
            // later ClearSpellSlots(old). Retain that same temporary read view
            // while the host pays the returned immediate mirror writes.
            let mut rebound = macros.cloned();
            let from = out.len();
            super::slots::replace_spell(
                &mut actions.slots,
                old,
                new,
                macros,
                items,
                commands,
                &mut out,
            );
            for debt in &out[from..] {
                if let ActionDebt::MacroSpell { id, spell } = debt {
                    if let Some(record) = rebound.as_mut().and_then(|records| records.get_mut(id)) {
                        record.spell = *spell as i32;
                    }
                }
            }
            let was = actions.book.has(old);
            actions.book.spells.remove(&old);
            list_unlearn(old, &mut actions.book);
            actions.book.spells.insert(new);
            list_learn(new, &mut actions.book, spells);
            unlist_opener(old, &mut actions.book);
            register_in_book(new, spells, &mut actions.book);
            unlist_opener(old, &mut actions.book);
            actions.learned.unregistered(old);
            actions.learned.registered(new, spells);
            if let Some(spells) = spells {
                actions.reactive.learned(new, &spells.catalog);
            }
            left(actions, old, was, false, player, spells, &mut out);
            entered(
                actions,
                new,
                Some(old),
                player,
                spells,
                lines,
                line(new, spells),
                &mut out,
            );
            if player.is_some() {
                actions.learned.unregistered(old);
                if spells.is_some_and(|s| s.catalog.get(old).is_some()) {
                    super::slots::clear_spell(
                        &mut actions.slots,
                        old,
                        rebound.as_ref(),
                        items,
                        commands,
                        &mut out,
                    );
                }
                actions.learned.learned(new, spells);
            }
        }
        _ => return None,
    }
    Some(out)
}

/// Begin source arrival replay. Each subsequent learn is its own host step so
/// Lua listeners can read the list that this learn left before the next one.
pub(crate) fn arrival_begin(actions: &mut Actions) -> Vec<u32> {
    actions.book.forms.clear();
    actions.reactive.reset();
    actions.book.initial.clone()
}
pub(crate) fn arrival_learn(
    actions: &mut Actions,
    id: u32,
    spells: Option<&Spells>,
) -> Vec<ActionDebt> {
    let mut out = Vec::new();
    let Some(spells) = spells else { return out };
    if spells
        .catalog
        .get(id)
        .is_some_and(|d| d.effects[0] == benilla_formats::SPELL_EFFECT_LANGUAGE)
    {
        out.push(signal("LANGUAGE_LIST_CHANGED"));
    }
    actions.reactive.learned(id, &spells.catalog);
    if forms::form_learned(&mut actions.book.forms, id, None, &spells.catalog) {
        out.push(signal("UPDATE_SHAPESHIFT_FORMS"));
    }
    out
}
pub(crate) fn arrival_form_edits(actions: &mut Actions, spells: Option<&Spells>, another: bool) {
    if let Some(spells) = spells {
        let edits = if another {
            actions.book.form_edits.clone().unwrap_or_default()
        } else {
            actions.book.form_edits.take().unwrap_or_default()
        };
        for edit in edits {
            edit.apply(&mut actions.book.forms, &spells.catalog);
        }
    }
}
/// These are separate source places: the book listeners and macro derivation
/// finish before the first staged word reaches the action table.
pub(crate) fn arrival_book_ready() -> Vec<ActionDebt> {
    vec![signal("SPELLS_CHANGED")]
}
pub(crate) fn arrival_slots(actions: &mut Actions) -> Vec<ActionDebt> {
    let mut out = Vec::new();
    let book = &actions.book;
    for action in actions.slots.load_staged(|id| book.has(id)) {
        out.push(ActionDebt::Slot {
            action,
            word: actions.slots.button(action).copied(),
        });
    }
    out.push(ActionDebt::Signal {
        event: "ACTIONBAR_SLOT_CHANGED",
        args: vec![ScriptValue::Int(0)],
    });
    out
}
#[cfg(test)]
pub(crate) fn arrival_finish(actions: &mut Actions, spells: Option<&Spells>) -> Vec<ActionDebt> {
    let mut out = arrival_book_ready();
    out.extend(arrival_slots(actions));
    arrival_form_edits(actions, spells, false);
    out
}
pub(crate) fn normalize_ranks(
    slots: &mut ActionSlots,
    known: &BTreeSet<u32>,
    lines: Option<&SkillLineCatalog>,
    commands: &Sender<ClientCommand>,
    out: &mut Vec<ActionDebt>,
) {
    let Some(lines) = lines else { return };
    let fixes: Vec<_> = slots
        .staged
        .values()
        .filter(|b| b.kind == benilla_protocol::messages::ACTION_KIND_SPELL)
        .filter_map(|b| {
            let top = lines.highest_known_rank(b.action, known)?;
            (top != b.action).then_some((b.slot, top))
        })
        .collect();
    for (slot, top) in fixes {
        if let Some(button) = slots.staged.get_mut(&slot) {
            button.action = top;
            if commands
                .send(ClientCommand::SetActionButton {
                    button: slot,
                    packed: top | (u32::from(button.kind) << 24),
                })
                .is_err()
            {
                out.push(ActionDebt::SendFailed("SetActionButton"));
            }
        }
    }
}
/// `LearnSpell 0x5e9c20`'s list legs: the profession lists append with no duplicate check
/// (`0x5e9d72`), the craft lists only a spell they lack (`0x5e9db3`, `0x5e9e0f`); and a spell with
/// no `Attributes & 0x20`, no cast UI and `SPELL_EFFECT_TRADE_SKILL` first takes the player's
/// effect slot its misc value names (`0x5e9c8e`, `0x5e9d88`, `0x5e9e1c`-`0x5e9e36`), the one write
/// of `CGPlayer_C+0x1d10`; its reader indexes below 4 (`0x5ea360`).
fn list_learn(spell_id: u32, actions: &mut PlayerActions, spells: Option<&Spells>) {
    actions.profession_order.push(spell_id);
    if !actions.craft_order.contains(&spell_id) {
        actions.craft_order.push(spell_id);
    }
    let slot = spells.and_then(|s| s.catalog.get(spell_id)).and_then(|d| {
        let opens_window = d.attributes & benilla_formats::SPELL_ATTR_IS_TRADESKILL == 0
            && (d.cast_ui as i32) <= 0
            && d.effects[0] == benilla_formats::SPELL_EFFECT_TRADE_SKILL;
        usize::try_from(d.effect_misc_value[0])
            .ok()
            .filter(|&misc| opens_window && misc < 4)
    });
    if let Some(slot) = slot {
        actions.effect_slots[slot] = Some(spell_id);
    }
}

/// `UnlearnSpell 0x5e9fe0`'s list legs: the profession lists' backward scan takes out the last
/// copy (`0x5ea0fe`, `0x5ea123`), the craft lists' forward scan the first (`0x5ea1b8`).
fn list_unlearn(spell_id: u32, actions: &mut PlayerActions) {
    if let Some(at) = actions
        .profession_order
        .iter()
        .rposition(|&id| id == spell_id)
    {
        actions.profession_order.remove(at);
    }
    if let Some(at) = actions.craft_order.iter().position(|&id| id == spell_id) {
        actions.craft_order.remove(at);
    }
}

/// `SPELL_EFFECT_STUCK` in `Effect[0]`, the registrar's test for `Stuck()`'s spell (`0x4b2614`).
const SPELL_EFFECT_STUCK: u32 = 0x54;

/// The registrar `0x4b25b0`'s effect legs this client keeps: the opener list, the dispel list, and
/// `Stuck()`'s spell `[0xb70098]`, which each registered spell whose `Effect[0]` is
/// `SPELL_EFFECT_STUCK` overwrites (`0x4b2614`-`0x4b261d`), so the last such learn holds it. No
/// unlearn clears it; the book's reset does.
fn register_in_book(spell_id: u32, spells: Option<&Spells>, actions: &mut PlayerActions) {
    list_opener(spell_id, spells, actions);
    list_dispels(spell_id, spells, actions);
    if spells
        .and_then(|s| s.catalog.get(spell_id))
        .is_some_and(|d| d.effects[0] == SPELL_EFFECT_STUCK)
    {
        actions.stuck_spell = Some(spell_id);
    }
}

/// `SPELL_EFFECT_OPEN_LOCK` in `Effect[0]`, the registrar's test for the opener list (`0x4b265e`).
const SPELL_EFFECT_OPEN_LOCK: u32 = 0x21;

/// The registrar's opener leg (`0x4b265e`-`0x4b2689`): a spell whose `Effect[0]` is
/// `SPELL_EFFECT_OPEN_LOCK` goes to the tail of [`PlayerActions::openers`], already listed or not.
/// An id with no record is not registered (`0x4b25c6`-`0x4b25e5`).
fn list_opener(spell_id: u32, spells: Option<&Spells>, actions: &mut PlayerActions) {
    if spells
        .and_then(|s| s.catalog.get(spell_id))
        .is_some_and(|d| d.effects[0] == SPELL_EFFECT_OPEN_LOCK)
    {
        actions.openers.push(spell_id);
    }
}

/// `SPELL_EFFECT_DISPEL` (38), the registrar's test for the dispel list (`0x4b26a2`).
const SPELL_EFFECT_DISPEL: u32 = 0x26;
/// `TARGET_UNIT_ENEMY` (vmangos `SpellDefines.h:31`): a dispel aimed there is an offensive one,
/// left off the dispel list (`0x4b26ab`).
const TARGET_UNIT_ENEMY: u32 = 6;

/// The registrar's dispel leg (`0x4b26a2`-`0x4b26ee`): each of the three effects that is
/// `SPELL_EFFECT_DISPEL` with `EffectImplicitTargetA` not 6 appends its `EffectMiscValue` to
/// [`PlayerActions::dispels`] when the list lacks it.
fn list_dispels(spell_id: u32, spells: Option<&Spells>, actions: &mut PlayerActions) {
    let Some(d) = spells.and_then(|s| s.catalog.get(spell_id)) else {
        return;
    };
    for i in 0..3 {
        let kind = d.effect_misc_value[i] as u32;
        if d.effects[i] == SPELL_EFFECT_DISPEL
            && d.effect_implicit_target_a[i] != TARGET_UNIT_ENEMY
            && !actions.dispels.contains(&kind)
        {
            actions.dispels.push(kind);
        }
    }
}

/// The unlearn's opener leg (`0x4b2d4a`-`0x4b2dae`): the last copy of `spell_id` leaves
/// [`PlayerActions::openers`], and the ones after it move up a place.
fn unlist_opener(spell_id: u32, actions: &mut PlayerActions) {
    if let Some(at) = actions.openers.iter().rposition(|&id| id == spell_id) {
        actions.openers.remove(at);
    }
}
