//! Recipe lists consume the same known-spell registrar, item cache and bag scope as normal casts.
use super::super::{
    actions::Spells,
    casting_inventory::{count_of, InventoryScope, InventoryWait},
    host::SharedState,
    inventory::records::{spell_desc_parts, tooltip_text, TokenCaster},
    query_cache::Ask,
    spell_facts::ActualFacts,
    spells::{self, SpellLevel},
    ClientCatalogs,
};
use benilla_formats::{
    SkillLineCatalog, SlaInfo, SpellDisplay, SPELL_ATTR_IS_TRADESKILL, SPELL_EFFECT_CREATE_ITEM,
    SPELL_EFFECT_ENCHANT_ITEM, SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY, SPELL_EFFECT_LEARN_PET_SPELL,
    SPELL_EFFECT_LEARN_SPELL,
};
use benilla_protocol::{
    messages::{PlayerSkillSlot, PLAYER_SKILL_SLOTS},
    ObjectFields,
};
use benilla_ui::script::{
    spell_owner, CraftDifficulty, CraftReagent, CraftRecipe, CraftState, CraftTooltip, TooltipText,
    TradeSkillDifficulty, TradeSkillReagent, TradeSkillRecipe, TradeSkillState,
};

fn pet_knows(book: &[benilla_protocol::messages::PetActionEntry], spell: u32) -> bool {
    book.iter().any(|entry| entry.is_spell() && entry.action() == spell)
}

const PET_TARGET: u32 = 5;
const ENCHANTING: u32 = 3;

fn player(s: &SharedState) -> Option<&ObjectFields> {
    Some(&s.objects.object(s.objects.active_player()?)?.fields)
}

fn skill_slot(fields: &ObjectFields, line: u32) -> Option<PlayerSkillSlot> {
    (0..PLAYER_SKILL_SLOTS)
        .filter_map(|i| fields.player_skill(i))
        .find(|s| u32::from(s.skill_id) == line)
}

fn plus_perm(rank: u32, max: u32, bonus: u32) -> (u32, u32) {
    let with_bonus = |v: u32| if v > 0 { v + bonus } else { 0 };
    (with_bonus(rank), with_bonus(max))
}

fn rank(fields: &ObjectFields, line: u32) -> (u32, u32) {
    skill_slot(fields, line).map_or((0, 0), |s| {
        plus_perm(
            u32::from(s.value),
            u32::from(s.max),
            u32::from(s.perm_bonus as u16),
        )
    })
}

pub(super) fn line_now(
    s: &SharedState,
    catalogs: &ClientCatalogs,
    line: u32,
) -> (String, u32, u32) {
    let Some(row) = catalogs.skill_lines.as_ref().and_then(|l| l.line(line)) else {
        return ("UNKNOWN".into(), 0, 0);
    };
    let (value, max) = player(s).map_or((0, 0), |p| rank(p, line));
    (row.name.clone(), value, max)
}

fn difficulty(rank: i32, low: i32, high: i32) -> TradeSkillDifficulty {
    if rank >= high {
        TradeSkillDifficulty::Trivial
    } else if rank >= (low + high) / 2 {
        TradeSkillDifficulty::Easy
    } else if rank >= low {
        TradeSkillDifficulty::Medium
    } else {
        TradeSkillDifficulty::Optimal
    }
}

pub(super) struct Book<'a> {
    shared: &'a SharedState,
    catalogs: &'a ClientCatalogs,
    me: &'a ObjectFields,
    spells: &'a Spells,
    lines: &'a SkillLineCatalog,
}

struct Materials {
    reagents: Vec<TradeSkillReagent>,
    available: u32,
    tools: Vec<(String, bool)>,
    pending: Vec<u32>,
}

impl<'a> Book<'a> {
    pub(super) fn new(shared: &'a SharedState, catalogs: &'a ClientCatalogs) -> Option<Self> {
        Some(Self {
            shared,
            catalogs,
            me: player(shared)?,
            spells: catalogs.spells.as_ref()?,
            lines: catalogs.skill_lines.as_ref()?,
        })
    }

    fn ability(&self, spell: u32) -> Option<&SlaInfo> {
        self.lines.ability(
            spell,
            self.me.unit_race().unwrap_or(0),
            self.me.unit_class().unwrap_or(0),
        )
    }

    pub(super) fn line_for(&self, spell: u32) -> Option<u32> {
        Some(self.ability(spell)?.skill_id)
    }

    pub(super) fn in_trade(&self, spell: u32, line: u32) -> bool {
        self.spells
            .catalog
            .get(spell)
            .is_some_and(|d| d.attributes & SPELL_ATTR_IS_TRADESKILL != 0)
            && self.line_for(spell) == Some(line)
    }

    pub(super) fn in_craft(&self, spell: u32, kind: u32) -> bool {
        self.spells
            .catalog
            .get(spell)
            .is_some_and(|d| d.cast_ui == kind && d.attributes & SPELL_ATTR_IS_TRADESKILL == 0)
    }

    fn icon(&self, item: &benilla_protocol::ItemInfo) -> Option<String> {
        self.catalogs
            .item_displays
            .as_ref()?
            .get(item.display_info_id)?
            .icon
            .clone()
    }

    fn materials(&self, d: &SpellDisplay) -> Materials {
        let count = |id| count_of(self.me, &self.shared.objects, id, InventoryScope::DEFAULT);
        let cache = &self.shared.casting_items;
        let mut available = u32::MAX;
        let mut reagents = Vec::new();
        for &(item, need) in d
            .reagents
            .iter()
            .filter(|&&(id, count)| id != 0 && count != 0)
        {
            let have = count(item);
            let record = cache.template(item, 0, Ask::Read);
            reagents.push(TradeSkillReagent {
                item,
                need,
                have,
                name: record.map(|r| r.name.clone()),
                icon: record.and_then(|r| self.icon(r)),
            });
            available = available.min(have / need);
        }
        if reagents.is_empty() {
            available = 0;
        }
        let mut tools = Vec::new();
        let mut pending = Vec::new();
        if d.requires_spell_focus != 0 {
            if let Some(name) = self
                .catalogs
                .spell_focus
                .as_ref()
                .and_then(|c| c.name(d.requires_spell_focus))
            {
                // Only the server tests proximity to the spell focus.
                tools.push((name.to_owned(), true));
            }
        }
        for item in d.totems.into_iter().filter(|id| *id != 0) {
            if let Some(record) = cache.template(item, 0, Ask::Read) {
                tools.push((record.name.clone(), count(item) > 0));
            } else {
                pending.push(item);
            }
        }
        Materials {
            reagents,
            available,
            tools,
            pending,
        }
    }

    pub(super) fn trade(&self, line: u32) -> Option<TradeSkillState> {
        let line_name = self.lines.line(line)?.name.clone();
        let (rank, max_rank) = rank(self.me, line);
        let recipes = self
            .shared
            .action_state
            .book
            .profession_order
            .iter()
            .copied()
            .filter(|&id| self.in_trade(id, line))
            .filter_map(|id| self.trade_row(id, true))
            .collect();
        Some(TradeSkillState {
            line,
            line_name,
            rank,
            max_rank,
            recipes,
        })
    }

    pub(super) fn trade_row(&self, id: u32, build: bool) -> Option<TradeSkillRecipe> {
        let d = self.spells.catalog.get(id)?;
        let ability = self.ability(id)?;
        let rank = skill_slot(self.me, ability.skill_id).map_or(0, |s| i32::from(s.value));
        let materials = self.materials(d);
        let item = d.effect_item_type[0];
        let cache = &self.shared.casting_items;
        let product = (item != 0)
            .then(|| cache.template(item, spell_owner(id), Ask::at(build, &self.shared.commands)))
            .flatten();
        let icon_pending = (item != 0 && product.is_none()).then_some(item);
        if let Some(item) = icon_pending.filter(|_| build) {
            cache.wait_for(item, InventoryWait::TradeSkillBuild);
        }
        let (product_item, min_made, max_made) = if d.effects[0] == SPELL_EFFECT_CREATE_ITEM {
            let base = d.effect_base_points[0].max(0) as u32;
            let dice = d.effect_base_dice[0].max(0) as u32;
            let sides = d.effect_die_sides[0].max(0) as u32;
            let min = (base + dice).max(1);
            (item, min, (base + sides * dice).max(min))
        } else {
            (0, 1, 1)
        };
        let (group, product_inv_type, product_item_level) = product
            .filter(|_| product_item != 0)
            .map_or((None, 0, 0), |record| {
                let category = self
                    .catalogs
                    .item_sub_classes
                    .as_ref()
                    .and_then(|table| table.name(record.class, record.subclass))
                    .unwrap_or("");
                (
                    Some((record.class, record.subclass, category.to_owned())),
                    record.inventory_type,
                    record.item_level,
                )
            });
        let low = if ability.trivial_low == 0 {
            ability.trivial_high.saturating_sub(25)
        } else {
            ability.trivial_low
        };
        let clock = self.shared.ui_clock.borrow().reading();
        Some(TradeSkillRecipe {
            group,
            spell_id: id,
            name: d.name.clone(),
            difficulty: difficulty(rank, low as i32, ability.trivial_high as i32),
            num_available: materials.available,
            icon: product.and_then(|r| self.icon(r)),
            min_made,
            max_made,
            product_item,
            product_inv_type,
            product_item_level,
            cooldown: self
                .shared
                .spell_state
                .cooldowns
                .info(id, 0, Some(d), clock.anchor)
                .ui_triple(clock.anchor, clock.ui_now),
            reagents: materials.reagents,
            tools: materials.tools,
            icon_pending,
            tools_pending: materials.pending,
        })
    }

    fn listed(&self, kind: u32) -> impl Iterator<Item = u32> + '_ {
        self.shared
            .action_state
            .book
            .craft_order
            .iter()
            .copied()
            .filter(move |&s| self.in_craft(s, kind))
    }

    pub(super) fn craft_line(&self) -> Option<(String, u32, u32)> {
        let line = self.line_for(self.listed(ENCHANTING).next()?)?;
        let name = self.lines.line(line)?.name.clone();
        let (rank, max) = if skill_slot(self.me, line).is_some() {
            rank(self.me, line)
        } else {
            // The source reads the words immediately before skill slot zero on a missing slot.
            let xp = self.me.player_xp().unwrap_or(0);
            plus_perm(
                xp & 0xffff,
                xp >> 16,
                self.me.player_next_level_xp().unwrap_or(0) >> 16,
            )
        };
        Some((name, rank, max))
    }

    pub(super) fn craft(&self, line: u32, kind: u32) -> CraftState {
        let (display_line, rank, max_rank) = (kind == ENCHANTING)
            .then(|| self.craft_line())
            .flatten()
            .map_or((None, 0, 0), |(name, rank, max)| (Some(name), rank, max));
        CraftState {
            display_line,
            rank,
            max_rank,
            craft_type: kind,
            name: self
                .lines
                .line(line)
                .map_or_else(|| format!("Skill {line}"), |r| r.name.clone()),
            recipes: self
                .listed(kind)
                .filter_map(|id| self.craft_row(id, kind))
                .collect(),
        }
    }

    pub(super) fn craft_row(&self, id: u32, kind: u32) -> Option<CraftRecipe> {
        let d = self.spells.catalog.get(id)?;
        let ability = self.ability(id);
        let materials = self.materials(d);
        let (training_point_cost, required_level) = self.pet_cost(d);
        Some(CraftRecipe {
            spell_id: id,
            name: d.name.clone(),
            sub_name: d.rank.clone().unwrap_or_default(),
            difficulty: self.craft_difficulty(d, ability),
            num_available: materials.available,
            icon: d.icon.clone(),
            description: self.description(id, d, kind),
            needs_item_target: matches!(
                d.effects[0],
                SPELL_EFFECT_ENCHANT_ITEM | SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY
            ),
            reagents: materials
                .reagents
                .into_iter()
                .map(|r| CraftReagent {
                    item: r.item,
                    name: r.name,
                    icon: r.icon,
                    have: r.have,
                    need: r.need,
                })
                .collect(),
            tools: materials.tools,
            tools_pending: materials.pending,
            tooltip: (0..3)
                .find_map(|i| match d.effects[i] {
                    SPELL_EFFECT_LEARN_SPELL => {
                        Some(CraftTooltip::Spell(d.effect_trigger_spell[i]))
                    }
                    SPELL_EFFECT_CREATE_ITEM => Some(CraftTooltip::Item(d.effect_item_type[i])),
                    _ => None,
                })
                .unwrap_or(CraftTooltip::Spell(id)),
            spell_level: d.spell_level,
            group: ability.map_or(0, |a| a.skill_id),
            skill_line: ability
                .and_then(|a| self.lines.line(a.skill_id))
                .map(|r| r.name.clone()),
            training_point_cost,
            required_level,
        })
    }

    fn craft_difficulty(&self, d: &SpellDisplay, ability: Option<&SlaInfo>) -> CraftDifficulty {
        if let Some(a) = ability.filter(|a| a.trivial_high != 0) {
            let total = skill_slot(self.me, a.skill_id).map_or(0, |slot| {
                let bonus = if slot.value > 0 {
                    i32::from(slot.perm_bonus as u16)
                } else {
                    0
                };
                (i32::from(slot.value) + bonus + i32::from(slot.temp_bonus)).max(0)
            });
            let high = a.trivial_high as i32;
            let low = if a.trivial_low == 0 {
                high - 25
            } else {
                a.trivial_low as i32
            };
            return difficulty(total, low, high).into();
        }
        let Some(i) = d
            .effects
            .iter()
            .position(|e| *e == SPELL_EFFECT_LEARN_SPELL)
        else {
            return CraftDifficulty::None;
        };
        let spell = d.effect_trigger_spell[i];
        let at_pet = d.effect_implicit_target_a[i] == PET_TARGET
            || d.effect_implicit_target_b[i] == PET_TARGET;
        let used = if at_pet {
            self.me
                .unit_summon()
                .and_then(|guid| self.pet_book(guid))
                .is_some_and(|book| pet_knows(book, spell) || self.pet_knows_later(spell, book))
        } else {
            self.shared.action_state.book.spells.contains(&spell)
        };
        if used {
            CraftDifficulty::Used
        } else {
            CraftDifficulty::None
        }
    }

    fn pet_book(&self, guid: u64) -> Option<&[benilla_protocol::messages::PetActionEntry]> {
        self.shared.objects.object(guid)?;
        self.shared.pet.book_for(guid)
    }

    fn pet_ability(
        &self,
        pet: &ObjectFields,
        spell: u32,
    ) -> Option<(u32, benilla_formats::LineAbility)> {
        let record = self.shared.names.creature_record(pet.object_entry()?)?;
        let family = self
            .catalogs
            .pet_families
            .as_ref()?
            .0
            .get(record.pet_family)?;
        family
            .skill_lines
            .into_iter()
            .find_map(|line| Some((line, *self.lines.line_ability(line, spell)?)))
    }

    fn pet_knows_later(&self, mut spell: u32, known: &[benilla_protocol::messages::PetActionEntry]) -> bool {
        let Some(pet) = self
            .me
            .unit_summon()
            .and_then(|g| self.shared.objects.object(g))
        else {
            return false;
        };
        for _ in 0..16 {
            let Some((_, ability)) = self
                .pet_ability(&pet.fields, spell)
                .filter(|(_, row)| row.superseded_by > 0)
            else {
                return false;
            };
            spell = ability.superseded_by;
            if pet_knows(known, spell) {
                return true;
            }
        }
        false
    }

    fn pet_cost(&self, d: &SpellDisplay) -> (u32, i32) {
        let Some(pet) = self.shared.objects.object(self.shared.pet.guid())
        else {
            return (0, 0);
        };
        let mut cost = 0;
        let mut level = 0;
        for i in 0..3 {
            if d.effects[i] != SPELL_EFFECT_LEARN_PET_SPELL
                && (d.effects[i] != SPELL_EFFECT_LEARN_SPELL
                    || d.effect_implicit_target_a[i] != PET_TARGET)
            {
                continue;
            }
            let learned = d.effect_trigger_spell[i];
            if let Some((line, ability)) = self.pet_ability(&pet.fields, learned) {
                cost = ability.train_points;
                if let Some(record) = self.spells.catalog.get(learned) {
                    let min = self
                        .lines
                        .race_class(
                            line,
                            pet.fields.unit_race().unwrap_or(0),
                            pet.fields.unit_class().unwrap_or(0),
                        )
                        .map_or(0, |row| row.min_level);
                    level = record.spell_level.max(min) as i32;
                }
            }
        }
        (cost, level)
    }

    fn description(&self, id: u32, d: &SpellDisplay, kind: u32) -> Option<TooltipText> {
        let (id, pet) = if d.description.as_ref().is_some_and(|t| !t.is_empty()) {
            (id, kind == 1)
        } else {
            (0..3).find_map(|i| {
                let effect = d.effects[i];
                if !matches!(
                    effect,
                    SPELL_EFFECT_LEARN_SPELL | SPELL_EFFECT_LEARN_PET_SPELL
                ) {
                    return None;
                }
                let id = d.effect_trigger_spell[i];
                self.spells.catalog.get(id)?;
                Some((id, effect == SPELL_EFFECT_LEARN_PET_SPELL))
            })?
        };
        let fields = if pet {
            self.me
                .unit_summon()
                .and_then(|g| self.shared.objects.object(g))
                .map(|o| &o.fields)
        } else {
            Some(self.me)
        };
        let facts = ActualFacts::from_state(self.shared);
        let level = |d: &SpellDisplay| {
            if pet {
                fields.and_then(|f| f.unit_level()).unwrap_or(0)
            } else {
                facts.level(self.catalogs, d)
            }
        };
        let mods = &self.shared.spell_state.modifiers;
        let cost = |d: &SpellDisplay| {
            fields.map_or(-1, |f| {
                spells::power::power_cost_at(d, f, SpellLevel::Player(&level), mods)
            })
        };
        let per_second =
            |d: &SpellDisplay| spells::power::per_second_cost(d, SpellLevel::Player(&level));
        let home = self
            .shared
            .inventory
            .home_bind
            .and_then(|id| self.catalogs.inventory.areas.as_ref()?.resolve(id as i32));
        let parts = spell_desc_parts(
            Some(self.spells),
            id,
            TokenCaster {
                level: &level,
                power_cost: &cost,
                power_per_second: &per_second,
            },
            home,
            &|| self.me.unit_gender().unwrap_or(0),
            Some(mods),
        )
        .unwrap_or_default();
        Some(tooltip_text(parts))
    }
}
