//! Adapted from pinned631. Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::casting_inventory::walk::{find_item, ItemSearch};
use benilla_formats::{LockSlot, LOCK_KEY_ITEM, LOCK_KEY_SKILL};
use benilla_protocol::ObjectFields;
use menilla_session::world::ObjectWorld;
/// The wire facts the Action gate and the requirement fallback read, gathered by the caller.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GoFacts {
    /// The stored `GAMEOBJECT_STATE` (`go+0x27c`), from `source go_anim::go_state`.
    pub(crate) state: u32,
    /// `GAMEOBJECT_FLAGS & GO_FLAG_LOCKED (0x2)`.
    pub(crate) flag_locked: bool,
    /// `GAMEOBJECT_LEVEL`, the zero-`Skill` fallback's base. vmangos sets it only on transports
    /// (`GameObject.cpp:247`), so there the fallback asks nothing and the server gates.
    pub(crate) level: u32,
}

/// The known spell the resolver last matched to a skill slot by lock type, and what it compared:
/// the out-params `0x5f84e5`-`0x5f850d` write at each match, before the value test, so after a scan
/// with no sufficient opener they hold the last one tried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LockMatch {
    pub(crate) spell: u32,
    /// The skill the spell provides ([`benilla_formats::SpellDisplay::open_lock_skill`]).
    pub(crate) points: i32,
    /// The slot's requirement ([`required_skill`]).
    pub(crate) required: i32,
}

/// The resolver's verdict: the reference's return and its spell-id out-param in one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LockOutcome {
    /// No `Lock.dbc` row (`0x5f8180` null) or every slot empty: opens by `CMSG_GAMEOBJ_USE`.
    Unlocked,
    /// A skill slot satisfied by this known `OPEN_LOCK` spell, cast at the object.
    OpenBySpell(u32),
    /// A key slot whose item we carry, by the key's entry; the reference casts the item's ON_USE
    /// spell (`0x5d8c80`).
    OpenByKey(u32),
    /// A lock no slot satisfies: the client-local refusal, no packet.
    Unmet,
}

impl LockOutcome {
    /// `usable 0x5f3130`'s lock arm: not usable only for [`Self::Unmet`] with `GO_FLAG_LOCKED` set
    /// (`0x5f32a6`). With the flag clear the arm is skipped, so a herb node you cannot gather keeps
    /// the lit `GatherHerbs` cursor and toasts on the click.
    pub(crate) fn blocks_usable(self, flag_locked: bool) -> bool {
        flag_locked && self == LockOutcome::Unmet
    }
}

/// The Action gate's inputs off a hovered GameObject's store and its resolved state. `None` gives
/// the wire defaults, under which every gated slot is inapplicable rather than free.
pub(crate) fn go_facts(go: Option<(&ObjectFields, u32)>) -> GoFacts {
    match go {
        Some((store, state)) => GoFacts {
            state,
            flag_locked: store.gameobject_flags() & GO_FLAG_LOCKED != 0,
            level: store.gameobject_level(),
        },
        None => GoFacts {
            state: benilla_formats::GO_STATE_ACTIVE,
            flag_locked: false,
            level: 0,
        },
    }
}

/// `GO_FLAG_LOCKED` (vmangos `GameObjectDefines.h:75`): selects the Action 1 slots and arms
/// `usable`'s lock check (`0x5f32a6`).
pub(crate) const GO_FLAG_LOCKED: u32 = 0x2;

/// The reference's lock resolver `0x5f83d0`. Walks the eight `Lock.dbc` slots in order:
/// - SKILL (2): past the Action gate, scan the opener list for an `OPEN_LOCK` effect whose
///   `EffectMiscValue` is the slot's `Index`; a match writes `matched` before the value test
///   (`0x5f84f8`-`0x5f850d`), then its effect value is compared to the requirement (`0x5f850f`).
/// - KEY (1): past the Action gate, look for the key item in our bags and keyring.
/// - NONE (0): skipped.
///
/// A SKILL or KEY slot makes the lock real even when the Action gate rejects it (`[ebp-1] = 1`
/// before `0x5f81d0`), so a door whose only opener is gated out refuses instead of falling through
/// to `CMSG_GAMEOBJ_USE`. Whether `matched` is set routes the toast (`0xdf` or `0xe0`); the
/// GameObject tooltip colours its lock lines by it (`0x52ab2b`, `0x52abd8`).
///
/// The first sufficient match is cast, so the scan order picks between two sufficient openers,
/// such as 6478 "Opening" and 22810 "Opening - No Text" on LockType 13, which every character
/// knows. `openers` is the opener list `0xb700b0` (`source ui_action::PlayerActions::openers`),
/// scanned from the front (`0x5f845d`-`0x5f851f`): the order `SMSG_INITIAL_SPELLS` listed them,
/// later learns at the tail. vmangos sends that packet in `std::unordered_map` order
/// (`Player.cpp:3458`, `Player.h:113`), so which of the two is cast varies by character.
pub(crate) fn resolve_lock(
    slots: &[LockSlot],
    openers: &[u32],
    spells: Option<&super::super::actions::Spells>,
    skill_lines: Option<&benilla_formats::SkillLineCatalog>,
    me: Option<&ObjectFields>,
    objects: &ObjectWorld,
    go: GoFacts,
    matched: &mut Option<LockMatch>,
) -> LockOutcome {
    let mut real = false;
    for slot in slots {
        match slot.key_type {
            LOCK_KEY_SKILL => {
                real = true;
                if !slot.available(go.state, go.flag_locked) {
                    continue;
                }
                let Some(spells) = spells else { continue };
                for &id in openers {
                    let Some(spell) = spells.catalog.get(id) else {
                        continue;
                    };
                    if spell.open_lock_type() != Some(slot.index) {
                        continue;
                    }
                    // `0x5f84f8`-`0x5f850d`: written on the LockType match, before the value test.
                    let skill = spell_skill_value(me, skill_lines, id);
                    let found = LockMatch {
                        spell: id,
                        points: spell.open_lock_skill(skill).unwrap_or(0),
                        required: required_skill(slot, go.level),
                    };
                    *matched = Some(found);
                    if found.points >= found.required {
                        return LockOutcome::OpenBySpell(id);
                    }
                }
            }
            LOCK_KEY_ITEM => {
                real = true;
                if !slot.available(go.state, go.flag_locked) {
                    continue;
                }
                if me.is_some_and(|s| holds_item(s, objects, slot.index)) {
                    return LockOutcome::OpenByKey(slot.index);
                }
            }
            _ => {}
        }
    }
    if real {
        LockOutcome::Unmet
    } else {
        LockOutcome::Unlocked
    }
}

/// `SPELL_EFFECT_OPEN_LOCK` (`0x5f82c0 cmp [ebx],0x21`).
const SPELL_EFFECT_OPEN_LOCK: u32 = 0x21;
/// `SPELL_EFFECT_OPEN_LOCK_ITEM` (`0x5f831c cmp [ebx],0x3b`).
const SPELL_EFFECT_OPEN_LOCK_ITEM: u32 = 0x3b;

/// `0x5f8260`, the targeting cursor's question for the pending spell (`[0xceac58]`) over a
/// GameObject, from the object dispatcher `0x4828d0` through `0x6e6460`. Unlike [`resolve_lock`]
/// it compares no skill values, so the cursor lights on a chest the skill cannot open and the
/// server refuses the click; no `Lock.dbc` row (`0x5f8180` null) is false, so the cursor greys over
/// a mailbox. For each of the spell's three effects (`0x5f83a2`): an `OPEN_LOCK` one passes a SKILL
/// slot whose `Index` is its `EffectMiscValue` (`0x5f82e0`-`0x5f82ec`), an `OPEN_LOCK_ITEM` one a
/// KEY slot whose `Index` is the cast item's entry (`0x5f8360`-`0x5f836c`); `cast_item` is that
/// entry, `None` when the record's guid (`0xceac48`) names no streamed item (`0x5f8344`). Either
/// slot's Action must hold (`0x5f81d0`).
pub(crate) fn spell_opens_lock(
    slots: &[LockSlot],
    spell: &benilla_formats::SpellDisplay,
    go: GoFacts,
    cast_item: Option<u32>,
) -> bool {
    let opens = |key_type: u32, index: u32| {
        slots.iter().any(|slot| {
            slot.key_type == key_type
                && slot.index == index
                && slot.available(go.state, go.flag_locked)
        })
    };
    (0..3).any(|i| {
        let skill = spell.effects[i] == SPELL_EFFECT_OPEN_LOCK
            && opens(LOCK_KEY_SKILL, spell.effect_misc_value[i] as u32);
        let key = spell.effects[i] == SPELL_EFFECT_OPEN_LOCK_ITEM
            && cast_item.is_some_and(|entry| opens(LOCK_KEY_ITEM, entry));
        skill || key
    })
}

/// The slot's requirement: `Skill[i]`, or `GAMEOBJECT_LEVEL × 5` when that is zero
/// (`0x5f84be`..`0x5f84ca`; `0x5f3490`..`0x5f349f` recomputes it for the `0xe0` toast's `%d`).
pub(crate) fn required_skill(slot: &LockSlot, go_level: u32) -> i32 {
    if slot.skill != 0 {
        slot.skill as i32
    } else {
        (go_level * 5) as i32
    }
}

/// Whether we carry item `entry`, by the reference's own walker, [`find_item`]
/// (`0x622270 → 0x622420`, mode 0: equipment, bags, backpack and keyring).
fn holds_item(
    store: &benilla_protocol::messages::ObjectFields,
    objects: &ObjectWorld,
    entry: u32,
) -> bool {
    find_item(store, objects, entry, ItemSearch::default()).is_some()
}

fn spell_skill_value(
    me: Option<&ObjectFields>,
    lines: Option<&benilla_formats::SkillLineCatalog>,
    id: u32,
) -> u32 {
    let (race, class) = me.map_or((0, 0), |m| {
        (m.unit_race().unwrap_or(0), m.unit_class().unwrap_or(0))
    });
    let Some(line) = lines.and_then(|c| c.spell_to_line(id, race, class)) else {
        return 0;
    };
    super::super::spells::level::skill_line_value(me, line)
}
