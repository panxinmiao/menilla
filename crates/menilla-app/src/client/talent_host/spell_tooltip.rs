//! Live spell tooltip facts for the stock Lua setters, including SetTalent's two rank views.
//! Adapted from pinned Benilla ui_tooltip/spell_view.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_formats::{RangeTargets, RangeUnit, SpellDisplay};
use benilla_protocol::{messages::power_display_scale, ObjectFields};
use benilla_ui::script::{
    KeyedArg, ReputationRequirement, SpellTooltipView, SpellViewQuery, TooltipText,
};

use super::super::{
    casting_inventory::{
        equipment::equipped_item_fits,
        walk::{find_item, ItemSearch},
    },
    inventory::records::{spell_desc_parts, tooltip_text, TokenCaster},
    query_cache::Ask,
    reputations::live::{faction_standing, RANK_BOUNDS},
    spell_facts::ActualFacts,
    spells::{self, SpellLevel},
    ClientCatalogs, SharedState,
};

pub(super) fn view(
    q: &SpellViewQuery,
    shared: &SharedState,
    catalogs: &ClientCatalogs,
    player: Option<&ObjectFields>,
) -> Option<SpellTooltipView> {
    let spells = catalogs.spells.as_ref()?;
    let spell = spells.catalog.get(q.spell_id)?;
    let facts = ActualFacts::from_state(shared);
    let mods = &shared.spell_state.modifiers;
    let caster_guid = if q.pet {
        player.and_then(ObjectFields::unit_pet_guid)
    } else {
        shared.objects.active_player()
    };
    let caster = if q.pet {
        caster_guid
            .and_then(|guid| shared.objects.object(guid))
            .map(|o| &o.fields)
    } else {
        player
    };
    let level = |d: &SpellDisplay| {
        if q.pet {
            d.skill_level(
                caster
                    .and_then(ObjectFields::unit_level)
                    .unwrap_or(0)
                    .saturating_mul(5),
            )
        } else {
            facts.level(catalogs, d)
        }
    };
    let power_cost = |d: &SpellDisplay| {
        caster.map_or(-1, |f| {
            spells::power::power_cost_at(d, f, SpellLevel::Known(level(d)), mods)
        })
    };
    let power_per_second =
        |d: &SpellDisplay| spells::power::per_second_cost(d, SpellLevel::Known(level(d)));
    let gender = || player.and_then(ObjectFields::unit_gender).unwrap_or(0);
    let home_area = shared
        .inventory
        .home_bind
        .and_then(|id| catalogs.inventory.areas.as_ref()?.resolve(id as i32));
    let description = spell_desc_parts(
        Some(spells),
        q.spell_id,
        TokenCaster {
            level: &level,
            power_cost: &power_cost,
            power_per_second: &power_per_second,
        },
        home_area,
        &gender,
        Some(mods),
    )
    .map(tooltip_text)
    .unwrap_or_default();

    let power = match spell.power_type {
        0 => "MANA",
        1 => "RAGE",
        2 => "FOCUS",
        3 => "ENERGY",
        4 => "HAPPINESS",
        _ => "HEALTH",
    };
    let resolved_cost = if caster.is_some() {
        power_cost(spell)
    } else if q.pet {
        0
    } else {
        spell.mana_cost as i32
    };
    let divisor = power_display_scale(spell.power_type);
    let amount = ((resolved_cost as u32) / divisor) as i32;
    let per_second = ((power_per_second(spell) as u32) / divisor) as i32;
    let cost = if per_second > 0 {
        Some(TooltipText::keyed(
            format!("{power}_COST_PER_TIME"),
            vec![
                KeyedArg::D(i64::from(amount)),
                KeyedArg::D(i64::from(per_second)),
            ],
        ))
    } else if amount > 0 {
        Some(TooltipText::keyed(
            format!("{power}_COST"),
            vec![KeyedArg::D(i64::from(amount))],
        ))
    } else {
        None
    };
    let range = if spell.tooltip_omits_range_line() {
        None
    } else {
        let range_caster = if q.pet {
            caster_guid
                .and_then(|guid| facts.range_unit(guid))
                .unwrap_or_else(|| RangeUnit::still(1.5))
        } else {
            facts.range_caster()
        };
        let attack_target = caster_guid
            .and_then(|guid| shared.attack.attack_target(guid))
            .and_then(|guid| facts.range_unit(guid));
        mods.min_max_range(
            spell,
            spells.ranges.get(spell.range_index),
            range_caster,
            RangeTargets {
                target: None,
                attack_target,
            },
        )
        .and_then(|(min, max)| {
            if max <= 0.0 {
                return None;
            }
            let round = |v: f32| v.round_ties_even() as i64;
            let yards = if min > 0.0 {
                format!("{}-{}", round(min), round(max))
            } else {
                round(max).to_string()
            };
            Some(TooltipText::keyed("SPELL_RANGE", vec![KeyedArg::S(yards)]))
        })
    };
    let cast_time = (!spell.tooltip_omits_cast_line()).then(|| {
        let ms =
            spells.cast_time_unclamped_ms(spell, caster, SpellLevel::Known(level(spell)), mods);
        cast_label(spell, ms, amount)
    });
    let ranged_ms = if spell.ranged_speed_cooldown() {
        player
            .and_then(ObjectFields::unit_ranged_attack_time)
            .unwrap_or(0)
    } else {
        0
    };
    let (own, category) = mods.spell_cooldowns(spell, ranged_ms);
    let recovery_ms = own.max(category);
    let cooldown = (recovery_ms > 0).then(|| {
        time_label(
            "SPELL_RECAST_TIME_SEC",
            "SPELL_RECAST_TIME_MIN",
            f64::from(recovery_ms),
        )
    });
    let requires_form = (spell.stances != 0 && !spell.form_mask_is_permissive())
        .then(|| {
            (0..32)
                .filter(|bit| spell.stances & (1 << bit) != 0)
                .filter_map(|bit| spells.forms.get(&(bit + 1)).map(|f| f.name.as_str()))
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|n| !n.is_empty());
    let form = caster.map_or(0, ObjectFields::unit_shapeshift_form);
    let form_met = (q.pet && caster.is_none())
        || ((1..=32).contains(&form) && spell.stances & (1 << (form - 1)) != 0);
    let requires_item = (spell.targets & 0x10 == 0 && spell.equipped_item_class >= 0)
        .then(|| {
            catalogs.item_sub_classes.as_ref()?.requirement_name(
                spell.equipped_item_class as u32,
                spell.equipped_item_subclass_mask,
            )
        })
        .flatten();
    let item_met = q.pet
        || player
            .is_none_or(|f| equipped_item_fits(spell, f, &shared.objects, &shared.casting_items));
    let mut item_misses = Vec::new();
    let mut item_line = |key, entries: &mut dyn Iterator<Item = (u32, u32)>| {
        let mut names = Vec::new();
        let mut met = true;
        if q.pet {
            return (None, met);
        }
        for (entry, count) in entries.filter(|&(entry, _)| entry != 0) {
            let Some(item) = shared.casting_items.template(entry, 0, Ask::Read) else {
                item_misses.push(entry);
                continue;
            };
            let name = if count > 1 {
                format!("{} ({count})", item.name)
            } else {
                item.name.clone()
            };
            if player.is_some_and(|f| {
                find_item(f, &shared.objects, entry, ItemSearch::default()).is_none()
            }) {
                met = false;
                names.push(format!("|cffff2020{name}|r"));
            } else {
                names.push(name);
            }
        }
        (
            (!names.is_empty()).then(|| TooltipText::copied(key).then(names.join(", "))),
            met,
        )
    };
    let (totems, totems_met) = item_line("SPELL_TOTEMS", &mut spell.totems.iter().map(|&e| (e, 1)));
    let (reagents, reagents_met) = item_line("SPELL_REAGENTS", &mut spell.reagents.iter().copied());
    let use_all = (spell.attributes_ex & 2 != 0)
        .then(|| TooltipText::copied(format!("SPELL_USE_ALL_{power}")));
    let requires_reputation = (spell.min_faction_id != 0).then(|| {
        let standing = player.map_or(0, |f| {
            faction_standing(
                &catalogs.factions,
                &shared.reputations,
                f.unit_race().unwrap_or(0),
                f.unit_class().unwrap_or(0),
                spell.min_faction_id,
            )
        });
        ReputationRequirement {
            faction: catalogs
                .factions
                .faction_name(spell.min_faction_id)
                .unwrap_or("UNKNOWN")
                .into(),
            rank: spell.min_reputation,
            met: standing >= RANK_BOUNDS[spell.min_reputation.min(8) as usize],
            female: gender() == 1,
        }
    });
    let chance = player.and_then(|p| {
        let (key, chance) = match spell.effects[0] {
            78 => ("CHANCE_TO_CRIT", p.player_crit_percentage()),
            20 if spell.passive => ("CHANCE_TO_DODGE", p.player_dodge_percentage()),
            22 if spell.passive => ("CHANCE_TO_PARRY", p.player_parry_percentage()),
            23 if spell.passive => ("CHANCE_TO_BLOCK", p.player_block_percentage()),
            _ => return None,
        };
        Some(TooltipText::keyed(
            key,
            vec![KeyedArg::F(f64::from(chance?))],
        ))
    });
    Some(SpellTooltipView {
        name: spell.name.clone(),
        rank: spell.rank.clone(),
        cost,
        range,
        cast_time,
        cooldown,
        recovery_ms,
        totems,
        totems_met,
        requires_item,
        item_met,
        requires_form,
        form_met,
        requires_reputation,
        reagents,
        reagents_met,
        chance,
        use_all,
        description,
        item_misses,
    })
}

fn cast_label(spell: &SpellDisplay, ms: i32, amount: i32) -> TooltipText {
    if ms > 0 {
        return time_label("SPELL_CAST_TIME_SEC", "SPELL_CAST_TIME_MIN", f64::from(ms));
    }
    let key = if ms < 0 {
        "SPELL_CAST_TIME_INSTANT"
    } else if spell.on_next_swing() {
        "SPELL_ON_NEXT_SWING"
    } else if spell.tooltip_on_next_ranged() {
        "SPELL_ON_NEXT_RANGED"
    } else if spell.tooltip_channeled() {
        "SPELL_CAST_CHANNELED"
    } else if spell.power_type == 0 && amount > 0 {
        "SPELL_CAST_TIME_INSTANT"
    } else {
        "SPELL_CAST_TIME_INSTANT_NO_MANA"
    };
    TooltipText::keyed(key, Vec::new())
}

fn time_label(seconds: &str, minutes: &str, ms: f64) -> TooltipText {
    let (key, time) = if ms >= 60_000.0 {
        (minutes, ms / 60_000.0)
    } else {
        (seconds, ms / 1000.0)
    };
    TooltipText::keyed(key, vec![KeyedArg::F(time)])
}
