//! Unit tooltip reads from pinned Benilla's ui_unit::enrich_unit and ui_unit::tooltip_facts.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::client::{
    names::{self, CreatureRecord, NameCache},
    query_cache::Ask,
    ClientCatalogs,
};
use benilla_formats::{FactionCatalog, SpellCatalog};
use benilla_protocol::{messages::ObjectType, ObjectFields};
use benilla_ui::script::{OwnerTitle, OwnerTitleKind, PetAbility, StudiedCreature, UnitState};
use menilla_session::world::ObjectWorld;

pub(super) fn enrich(
    state: &mut UnitState,
    fields: &ObjectFields,
    objects: &ObjectWorld,
    catalogs: &ClientCatalogs,
    names: &NameCache,
) {
    let record = fields
        .object_entry()
        .filter(|&entry| entry != 0)
        .and_then(|entry| names.creature_record(entry));
    if !state.is_player {
        if let Some(record) = record {
            state.subtitle = record.subname.clone();
            state.rank = names::gated_rank(Some(record), Some(fields));
            state.civilian = record.civilian;
            state.racial_leader = record.racial_leader;
        }
        // The template gate (0x612610) passes while the creature query is outstanding.
        if record.is_none_or(|r| r.type_flags & names::type_flags::NO_FACTION_TOOLTIP == 0) {
            state.faction_name = faction_name(&catalogs.factions, objects, fields);
        }
    }
    state.tooltip.health = fields.unit_health().unwrap_or(0);
    state.tooltip.owner = owner_title(
        fields,
        state.creature_type,
        catalogs.spells.as_ref().map(|s| &s.catalog),
        objects,
        names,
    );
    if fields.unit_dynamic_flags() & 0x10 != 0 {
        // A player has no creature record at +0xb30 (0x529d23).
        let record = record.filter(|_| fields.object_type() != Some(ObjectType::Player));
        state.tooltip.studied = Some(Box::new(studied(fields, record, catalogs)));
    }
}

fn faction_name(
    catalog: &FactionCatalog,
    objects: &ObjectWorld,
    fields: &ObjectFields,
) -> Option<String> {
    let id = catalog.template(fields.unit_faction_template()?)?.faction;
    let faction = catalog.reputation_faction(id)?;
    let me = &objects.object(objects.active_player()?)?.fields;
    if faction.tooltip_shows_for(me.unit_race().unwrap_or(0), me.unit_class().unwrap_or(0)) {
        catalog.faction_name(id).map(str::to_owned)
    } else {
        None
    }
}

/// 0x52fd30 chooses the charmer before the creator. Only a creator's spell can change its title.
fn owner_title(
    fields: &ObjectFields,
    creature_type: u32,
    spells: Option<&SpellCatalog>,
    objects: &ObjectWorld,
    names: &NameCache,
) -> Option<OwnerTitle> {
    let pet_or_minion = if creature_type == 1 {
        OwnerTitleKind::Pet
    } else {
        OwnerTitleKind::Minion
    };
    let (guid, kind) = if let Some(charmer) = fields.unit_charmed_by() {
        (charmer, pet_or_minion)
    } else {
        let creator = fields.unit_created_by()?;
        let effect = fields
            .unit_created_by_spell()
            .and_then(|id| spells?.get(id))
            .map(|spell| spell.effects[0]);
        let kind = match effect {
            Some(42) => OwnerTitleKind::Guardian,
            Some(50 | 74 | 87..=90 | 104..=107) => OwnerTitleKind::Creation,
            _ => pet_or_minion,
        };
        (creator, kind)
    };
    let owner = objects.object(guid).filter(|o| o.is_unit())?;
    let name = names
        .resolve_unit(guid, Some(&owner.fields), Ask::Read)
        .map(str::to_owned);
    Some(OwnerTitle { kind, name })
}

/// The studied-creature block (0x529a40). The diet is independent of tameability.
fn studied(
    fields: &ObjectFields,
    record: Option<&CreatureRecord>,
    catalogs: &ClientCatalogs,
) -> StudiedCreature {
    let resistances = std::array::from_fn(|i| fields.unit_resistance(i as u8).unwrap_or(0));
    let armor = match catalogs.armor_school {
        Some(school) => resistances[usize::from(school)],
        // 0x529ae6 reads the dword before the resistances when the DBC has no armor school.
        None => fields.unit_stat(4).unwrap_or(0) as i32,
    };
    let diet = catalogs
        .pet_families
        .as_ref()
        .zip(record)
        .and_then(|((families, foods), r)| {
            Some(foods.for_mask(families.get(r.pet_family)?.pet_food_mask))
        })
        .unwrap_or_default()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let tameable = record
        .filter(|r| r.type_flags & 1 != 0 && r.pet_family != 0)
        .map(|r| pet_abilities(r.pet_spell_list, catalogs));
    StudiedCreature {
        min_damage: fields.unit_min_damage().unwrap_or(0.0),
        max_damage: fields.unit_max_damage().unwrap_or(0.0),
        resistances,
        armor_school: catalogs.armor_school,
        armor,
        diet,
        tameable,
    }
}

fn pet_abilities(list: u32, catalogs: &ClientCatalogs) -> Vec<PetAbility> {
    let (Some(rows), Some(spells)) = (&catalogs.creature_spells, &catalogs.spells) else {
        return Vec::new();
    };
    rows.available_spells(list)
        .into_iter()
        .flatten()
        .filter_map(|id| spells.catalog.get(id))
        .map(|spell| PetAbility {
            name: spell.name.clone(),
            rank: spell.rank.clone().unwrap_or_default(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::SpellDisplay;
    use benilla_protocol::{EntityKind, SessionEvent};

    #[test]
    fn owner_titles_follow_the_held_charmer_or_the_creating_spells_first_effect() {
        const OWNER: u64 = 0x42;
        let mut objects = ObjectWorld::default();
        objects.apply(&SessionEvent::ObjectCreate {
            guid: OWNER,
            kind: EntityKind::Player,
            display_id: None,
            position: [0.; 3],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[(2, 0x19)]).into_created(ObjectType::Player),
        });
        let mut names = NameCache::default();
        names.insert_player(OWNER, "Ada".into(), None);
        let spells = SpellCatalog::from_displays(
            [(1, 42), (2, 87), (3, 108)]
                .into_iter()
                .map(|(id, effect)| {
                    let mut spell = SpellDisplay {
                        id,
                        ..Default::default()
                    };
                    spell.effects[0] = effect;
                    spell.effects[1] = 42;
                    (id, spell)
                })
                .collect(),
        );
        let title = |charmer, spell, creature_type| {
            let fields =
                ObjectFields::from_pairs(&[(10, charmer), (14, OWNER as u32), (146, spell)]);
            owner_title(&fields, creature_type, Some(&spells), &objects, &names)
        };
        let expected = |kind| {
            Some(OwnerTitle {
                kind,
                name: Some("Ada".into()),
            })
        };
        assert_eq!(title(0, 1, 7), expected(OwnerTitleKind::Guardian));
        assert_eq!(title(0, 2, 7), expected(OwnerTitleKind::Creation));
        assert_eq!(title(0, 3, 7), expected(OwnerTitleKind::Minion));
        assert_eq!(title(OWNER as u32, 1, 1), expected(OwnerTitleKind::Pet));
        assert_eq!(
            title(0x43, 1, 1),
            None,
            "the absent charmer wins over the held creator"
        );
    }
}
