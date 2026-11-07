//! Source skill-line level, with live item lookup for weapon substitutions.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_formats::{SkillLineCatalog, SpellCatalog, SpellDisplay};
use benilla_protocol::{messages::ItemInfo, ObjectFields};
pub(crate) fn skill_line_value(me: Option<&ObjectFields>, line: u32) -> u32 {
    let Some(me) = me else { return 0 };
    for s in
        (0..benilla_protocol::messages::PLAYER_SKILL_SLOTS).filter_map(|slot| me.player_skill(slot))
    {
        if u32::from(s.skill_id) == line {
            let mut value = i32::from(s.value);
            if value > 0 {
                value += i32::from(s.perm_bonus as u16);
            }
            return (value + i32::from(s.temp_bonus)).max(0) as u32;
        }
    }
    0
}
pub(crate) fn player_spell_level<'a>(
    me: Option<&ObjectFields>,
    lines: Option<&SkillLineCatalog>,
    spells: Option<&SpellCatalog>,
    d: &SpellDisplay,
    item: &dyn Fn(u32) -> Option<&'a ItemInfo>,
) -> u32 {
    let Some(me) = me else { return 0 };
    let mut id = d.id;
    if d.targets & 0x10 == 0
        && d.attributes_ex2 & 0x08000000 == 0
        && d.effects[0] != 0x19
        && d.equipped_item_class == 2
        && d.equipped_item_subclass_mask != 0
    {
        let raw = |hand: usize| {
            me.player_visible_item_entry([15, 16, 17][hand])
                .map(|entry| item(entry).map_or((0, 0), |i| (i.class, i.subclass)))
        };
        let weapon = |h| raw(h).is_some_and(|(class, _)| class == 2);
        for hand in 0..3 {
            if me.unit_flags() & 0x200000 != 0
                && match hand {
                    0 => weapon(0),
                    1 => !weapon(0) && weapon(1),
                    _ => false,
                }
            {
                continue;
            }
            if me.player_visible_item_flags([15, 16, 17][hand]) & 1 != 0 {
                continue;
            }
            let Some((class, subclass)) = raw(hand) else {
                continue;
            };
            if class == 2 && d.equipped_item_subclass_mask & 1u32.wrapping_shl(subclass) != 0 {
                if let Some(weapon) = spells.and_then(|s| s.weapon_skill_spell(subclass)) {
                    id = weapon;
                    break;
                }
            }
        }
    }
    let Some(record) = (if id == d.id {
        Some(d)
    } else {
        spells.and_then(|c| c.get(id))
    }) else {
        return 0;
    };
    let Some(line) = lines.and_then(|c| {
        c.spell_to_line(
            id,
            me.unit_race().unwrap_or(0),
            me.unit_class().unwrap_or(0),
        )
    }) else {
        return 0;
    };
    record.skill_level(skill_line_value(Some(me), line))
}
