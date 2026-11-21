//! Pinned631 item template/tooltip view and keyed spell text projection.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_formats::{ExpandAt, TokenPart};
use benilla_protocol::ItemInfo;
use benilla_ui::script::{AuraKey, KeyedArg, TextPart, TooltipText, UseFork};
/// What the `$`-tokens read of the caster, the active player for an item's lines (the expander's
/// pet argument is 0, `0x52da24`): its level for a spell, the per-level terms' level
/// (`TokenContext::level`), and the cost `$c` and the per-second cost `$p` print.
#[derive(Clone, Copy)]
pub(crate) struct TokenCaster<'a> {
    pub(crate) level: &'a dyn Fn(&benilla_formats::SpellDisplay) -> u32,
    pub(crate) power_cost: &'a dyn Fn(&benilla_formats::SpellDisplay) -> i32,
    pub(crate) power_per_second: &'a dyn Fn(&benilla_formats::SpellDisplay) -> i32,
}

#[cfg(test)]
impl TokenCaster<'static> {
    /// No player: every level 0, no cost to read (`0x6e3233`), and the per-second cost at level 0.
    const NONE: Self = Self {
        level: &|_| 0,
        power_cost: &|_| -1,
        power_per_second: &|d| {
            super::super::spells::power::per_second_cost(
                d,
                super::super::spells::SpellLevel::Known(0),
            )
        },
    };
}

#[cfg(test)]
/// A spell's `$`-substituted description, for item trigger and set-bonus lines. An empty one
/// yields `None` and the caller drops the whole line, prefix included: the item builder
/// (`0x52d8a0`) expands it (`0x5075f0`), tests the first byte (`0x52da29`) and on zero skips the
/// trigger block (`0x52da31`), so an undescribed spell such as a key's `Opening` prints no line.
fn spell_desc_text(
    spells: Option<&super::super::actions::Spells>,
    id: u32,
    caster: TokenCaster,
    home_area: Option<&str>,
    // The active player's `UNIT_FIELD_BYTES_0` byte 2, the `$g`/`$G` branch's input (`0x508214`).
    gender: &dyn Fn() -> u8,
    mods: Option<&super::super::spells::SpellModifiers>,
    // The VM's strings for the keyed `$d`/`$s` tokens.
    global: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let parts = spell_desc_parts(spells, id, caster, home_area, gender, mods)?;
    Some(benilla_formats::resolve_parts(
        &parts,
        global,
        &token_printf,
    ))
    .filter(|t| !t.is_empty())
}

/// [`spell_desc_text`]'s expansion with each template a token names left to be read where the
/// line shows; `None` for no description.
pub(crate) fn spell_desc_parts(
    spells: Option<&super::super::actions::Spells>,
    id: u32,
    caster: TokenCaster,
    home_area: Option<&str>,
    gender: &dyn Fn() -> u8,
    mods: Option<&super::super::spells::SpellModifiers>,
) -> Option<Vec<TokenPart>> {
    description_parts(
        spells?,
        Description::Spell(id),
        caster,
        home_area,
        gender,
        mods,
    )
}

/// AuraDescription expands at the packet's level and count, with effect and
/// duration modifiers disabled. Other token reads still use the active caster.
pub(crate) fn aura_desc_parts(
    spells: &super::super::actions::Spells,
    key: AuraKey,
    caster: TokenCaster,
    home_area: Option<&str>,
    gender: &dyn Fn() -> u8,
    mods: &super::super::spells::SpellModifiers,
) -> Option<Vec<TokenPart>> {
    description_parts(
        spells,
        Description::Aura(key),
        caster,
        home_area,
        gender,
        Some(mods),
    )
}

#[derive(Clone, Copy)]
enum Description {
    Spell(u32),
    Aura(AuraKey),
}

fn description_parts(
    sp: &super::super::actions::Spells,
    kind: Description,
    caster: TokenCaster,
    home_area: Option<&str>,
    gender: &dyn Fn() -> u8,
    mods: Option<&super::super::spells::SpellModifiers>,
) -> Option<Vec<TokenPart>> {
    let id = match kind {
        Description::Spell(id) => id,
        Description::Aura(key) => key.spell_id,
    };
    let d = sp.catalog.get(id)?;
    let (text, at) = match kind {
        Description::Spell(_) => (d.description.as_deref(), ExpandAt::default()),
        Description::Aura(key) => (
            d.aura_description.as_deref(),
            ExpandAt {
                level: u32::from(key.level),
                stack: if d.stack_amount > 1 {
                    u32::from(key.stack)
                } else {
                    1
                },
            },
        ),
    };
    let text = text.filter(|s| !s.is_empty())?;
    let ctx = benilla_formats::TokenContext {
        durations: &sp.durations,
        radii: &sp.radii,
        ranges: Some(&sp.ranges),
        level: caster.level,
        lookup: &|i| sp.catalog.get(i),
        mods: mods.map(|m| m as &dyn benilla_formats::SpellMods),
        power_cost: caster.power_cost,
        power_per_second: caster.power_per_second,
        unmodified_points: matches!(kind, Description::Aura(_)),
        gender,
        home_area: &|| home_area,
        // Never read: the parts leave each template to the read where the line shows.
        global: &|_| None,
        printf: &token_printf,
    };
    Some(benilla_formats::substitute_parts(text, d, &ctx, at))
}

/// The active player's `UNIT_FIELD_BYTES_0` byte 2, which `$g`/`$G` branch on (`0x508214`) and
/// the standing label genders by (`0x612bf0`); 0 with no player.
fn gender(me: Option<&benilla_protocol::ObjectFields>) -> u8 {
    me.and_then(|s| s.unit_gender()).unwrap_or(0)
}

/// The static tables a template view names its ids through, all loaded at startup.
#[derive(Clone, Copy, Default)]
pub(crate) struct ViewTables<'a> {
    pub(crate) skill_lines: Option<&'a benilla_formats::SkillLineCatalog>,
    pub(crate) factions: Option<&'a benilla_formats::FactionCatalog>,
    pub(crate) sub_classes: Option<&'a benilla_formats::ItemSubClassCatalog>,
    pub(crate) classes: Option<&'a benilla_formats::ItemClassCatalog>,
    pub(crate) icons: Option<&'a benilla_formats::ItemDisplayCatalog>,
    // `AreaTable.dbc` and `Map.dbc` names, for a zone-bound item's lines.
    pub(crate) areas: Option<&'a benilla_formats::QuestHeaderNames>,
    pub(crate) maps: Option<&'a benilla_formats::MapCatalog>,
}

/// An item record's view with what it reads of the player left open: the view, each spell line's
/// text empty and the reputation line `None`; each line's description expanded against the caster
/// as parts, its templates to be read where the line shows; and the reputation line's faction and
/// gendered label. The host reads it at the call ([`Self::live`]), the VM's copy now
/// ([`Self::resolved`]).
pub(crate) struct OpenView {
    view: benilla_ui::script::ItemTemplateView,
    texts: Vec<Vec<benilla_formats::TokenPart>>,
    rep: Option<(String, bool)>,
}

impl OpenView {
    /// The view with its texts read through `strings` now: a description that comes out empty
    /// drops its line (`0x52da29`).
    pub(crate) fn resolved(
        self,
        strings: benilla_ui::strings::Strings<'_>,
    ) -> benilla_ui::script::ItemTemplateView {
        let OpenView {
            mut view,
            texts,
            rep,
        } = self;
        let get = |key: &str| strings.global(key);
        view.spell_lines = std::mem::take(&mut view.spell_lines)
            .into_iter()
            .zip(texts)
            .filter_map(|(line, parts)| {
                let text = benilla_formats::resolve_parts(&parts, &get, &token_printf);
                (!text.is_empty()).then_some(benilla_ui::script::ItemSpellLine { text, ..line })
            })
            .collect();
        view.required_rep_line = rep.and_then(|(faction, female)| {
            benilla_ui::script::reputation_line(strings, &faction, view.required_rep_rank, female)
        });
        view
    }

    /// The view as the host hands it to a getter at the call, its texts read where they show.
    pub(crate) fn live(self) -> benilla_ui::script::LiveItemView {
        benilla_ui::script::LiveItemView {
            view: self.view,
            spell_texts: self.texts.into_iter().map(tooltip_text).collect(),
            rep: self.rep,
        }
    }
}

/// An item template's tooltip view ([`OpenView`]): the wire fields plus the strings only the app
/// resolves, the trigger-spell texts and the skill, spell and reputation requirements, the texts
/// read against `caster`, the bind point's `home_area` and the player's `gender`.
#[allow(clippy::too_many_arguments)] // what the record's lines read, each a store of its own
pub(crate) fn open_view(
    t: &ItemInfo,
    spells: Option<&super::super::actions::Spells>,
    mods: Option<&super::super::spells::SpellModifiers>,
    caster: TokenCaster,
    tables: ViewTables,
    home_area: Option<&str>,
    // The active player's gender byte, the trigger text's `$g`/`$G` branch (`0x508214`) and the
    // standing label's (`0x612bf0`).
    gender: u8,
) -> OpenView {
    let ViewTables {
        skill_lines,
        factions,
        sub_classes,
        classes,
        icons,
        areas,
        maps,
    } = tables;
    let spell_name = |id: u32| -> Option<String> {
        spells
            .and_then(|s| s.catalog.get(id))
            .map(|sd| sd.name.clone())
    };
    // A block with no description has no lines (`0x52da29`..`0x52da31`).
    let (spell_lines, texts): (Vec<_>, Vec<_>) = t
        .spells
        .iter()
        .filter(|s| s.spell_id != 0)
        .filter_map(|s| {
            let parts = spell_desc_parts(spells, s.spell_id, caster, home_area, &|| gender, mods)?;
            let line = benilla_ui::script::ItemSpellLine {
                trigger: s.trigger,
                spell_id: s.spell_id,
                text: String::new(),
                charges: s.charges,
                block: s.index,
                recipe: recipe_of(spells, s.spell_id),
            };
            Some((line, parts))
        })
        .unzip();
    // `ITEM_REQ_REPUTATION`'s faction (`0x854b8c`): a faction with no row reads the literal
    // `UNKNOWN` (`0x838044`, `0x52d800`), and the standing's label is gendered (`0x52d80f`).
    let rep = (t.required_rep_faction != 0).then(|| {
        let faction = factions
            .and_then(|c| c.faction_name(t.required_rep_faction))
            .unwrap_or("UNKNOWN");
        (faction.to_string(), gender == 1)
    });
    let view = benilla_ui::script::ItemTemplateView {
        name: t.name.clone(),
        quality: t.quality,
        class: t.class,
        subclass: t.subclass,
        inventory_type: t.inventory_type,
        proficiency_alt: sub_classes.and_then(|c| c.proficiency_alt(t.class, t.subclass)),
        proficiency_prereq: sub_classes
            .and_then(|c| c.proficiency_prerequisite(t.class, t.subclass)),
        item_level: t.item_level,
        // The five slots' ids that name a spell row, with their charges (`0x4fe890`).
        spell_slots: t
            .spells
            .iter()
            .filter_map(|s| spell_name(s.spell_id).map(|n| (n, s.charges)))
            .collect(),
        hide_subclass: sub_classes.is_some_and(|c| c.hides_name(t.class, t.subclass)),
        // `GetItemInfo`'s type pair, as it reads them as it runs.
        item_type: super::live::ClassNames {
            classes,
            sub_classes,
        }
        .item_type(t),
        item_sub_type: super::live::ClassNames {
            classes,
            sub_classes,
        }
        .item_sub_type(t),
        // The tooltip's spelling: the display name alone.
        sub_class_display: sub_classes
            .and_then(|c| c.display_name(t.class, t.subclass))
            .map(str::to_string),
        flags: t.flags,
        bonding: t.bonding,
        max_count: t.max_count,
        // The stack size, `GetItemInfo`'s `itemStackCount`; `max_count` is the unique cap.
        stackable: t.stackable,
        // `GetItemInfo`'s `itemTexture`, the bag slots' `ItemDisplayInfo.dbc` icon.
        icon: icons
            .and_then(|i| i.get(t.display_info_id))
            .and_then(|d| d.icon.clone()),
        start_quest: t.start_quest,
        container_slots: t.container_slots,
        stats: t.stats.clone(),
        damages: t.damages.iter().map(|d| (d.min, d.max, d.school)).collect(),
        delay_ms: t.delay_ms,
        armor: t.armor,
        block: t.block,
        resistances: t.resistances,
        max_durability: t.max_durability,
        required_level: t.required_level,
        allowable_class: t.allowable_class,
        allowable_race: t.allowable_race,
        required_skill: t.required_skill,
        required_skill_rank: t.required_skill_rank,
        required_skill_name: (t.required_skill != 0)
            .then(|| {
                skill_lines
                    .and_then(|sl| sl.line(t.required_skill))
                    .map(|l| l.name.clone())
            })
            .flatten(),
        required_spell: t.required_spell,
        required_spell_name: (t.required_spell != 0)
            .then(|| spell_name(t.required_spell))
            .flatten(),
        // Knowing the spell or a later rank of it meets the requirement (`0x60c740`,
        // `0x60c8d0`).
        required_spell_ranks: match (t.required_spell, skill_lines) {
            (0, _) => Vec::new(),
            (id, Some(c)) => c.rank_and_later(id),
            (id, None) => vec![id],
        },
        required_honor_rank: t.required_honor_rank,
        required_city_rank: t.required_city_rank,
        required_rep_line: None,
        required_rep_faction: t.required_rep_faction,
        required_rep_rank: t.required_rep_rank,
        lock_id: t.lock_id,
        spell_lines,
        description: t.description.clone(),
        page_text: t.page_text,
        sell_price: t.sell_price,
        item_set: t.item_set,
        random_property: t.random_property,
        // Block 0's charges, unfiltered (`+0x144`), the sell price's charge scale (`0x52e432`).
        spell_charges_0: t.spell_charges_0,
        // The area and map a zone-bound item names (`0x52bac9`..`0x52bb3e`): an id above 0 with
        // a row.
        area_name: i32::try_from(t.area)
            .ok()
            .filter(|&id| id > 0)
            .and_then(|id| areas?.resolve(id))
            .map(str::to_string),
        map_name: (t.map != 0 && i32::try_from(t.map).is_ok())
            .then(|| maps?.name(t.map))
            .flatten()
            .map(str::to_string),
        area: t.area,
        map: t.map,
        teaches: taught_spell(t, spells, skill_lines),
    };
    OpenView { view, texts, rep }
}

fn recipe_of(
    spells: Option<&super::super::actions::Spells>,
    spell_id: u32,
) -> Option<benilla_ui::script::ItemRecipe> {
    let catalog = &spells?.catalog;
    let d = catalog.get(spell_id).filter(|d| d.effects[0] == 36)?;
    let taught = catalog
        .get(d.effect_trigger_spell[0])
        .filter(|t| t.effects[0] == 24)?;
    Some(benilla_ui::script::ItemRecipe {
        product: taught.effect_item_type[0],
        reagents: taught
            .reagents
            .iter()
            .filter(|&&(id, _)| id as i32 > 0)
            .map(|&(id, count)| (id, count as i32))
            .collect(),
    })
}

fn taught_spell(
    t: &ItemInfo,
    spells: Option<&super::super::actions::Spells>,
    skill_lines: Option<&benilla_formats::SkillLineCatalog>,
) -> Option<benilla_ui::script::TaughtSpell> {
    let block = t.spells.iter().find(|s| s.index == 0)?;
    let d = spells?.catalog.get(block.spell_id)?;
    (d.effects[0] == 36).then(|| {
        let taught = d.effect_trigger_spell[0];
        benilla_ui::script::TaughtSpell {
            ranks: skill_lines.map_or_else(|| vec![taught], |c| c.rank_and_later(taught)),
            pet: d.effect_implicit_target_a[0] == 5 || d.effect_implicit_target_b[0] == 5,
        }
    })
}

pub(crate) fn token_printf(template: &str, args: &[benilla_formats::TokenNumber]) -> String {
    let args: Vec<_> = args
        .iter()
        .map(|n| match n {
            benilla_formats::TokenNumber::Int(v) => benilla_ui::strings::Arg::D(*v),
            benilla_formats::TokenNumber::Float(v) => benilla_ui::strings::Arg::F(*v),
        })
        .collect();
    benilla_ui::strings::fill(template, &args)
}

pub(crate) fn tooltip_text(parts: Vec<benilla_formats::TokenPart>) -> TooltipText {
    use benilla_formats::{TokenNumber, TokenPart};
    TooltipText(
        parts
            .into_iter()
            .map(|p| match p {
                TokenPart::Text(t) => TextPart::Text(t),
                TokenPart::Keyed {
                    key,
                    ordinal,
                    args,
                    raw,
                } => TextPart::Keyed {
                    key,
                    // A negative ordinal reads as none, the bare key (`0x703c89`).
                    ordinal: ordinal.and_then(|n| u32::try_from(n).ok()),
                    args: Some(
                        args.into_iter()
                            .map(|a| match a {
                                TokenNumber::Int(n) => KeyedArg::D(n),
                                TokenNumber::Float(x) => KeyedArg::F(x),
                            })
                            .collect(),
                    ),
                    or: raw,
                },
            })
            .collect(),
    )
}

pub(crate) fn use_fork(
    t: &benilla_protocol::ItemInfo,
    inst_flags: u32,
    item_text_id: u32,
) -> UseFork {
    if t.inventory_type != 0 && t.start_quest == 0 {
        UseFork::Equip
    } else {
        dispatch_fork(t, inst_flags, item_text_id)
    }
}

pub(crate) fn dispatch_fork(
    t: &benilla_protocol::ItemInfo,
    inst_flags: u32,
    item_text_id: u32,
) -> UseFork {
    if t.unwraps_gift(inst_flags) {
        UseFork::Unwrap
    } else if t.begins_gift_wrap(inst_flags) {
        UseFork::WrapPaper
    } else if t.start_quest != 0 {
        UseFork::Quest
    } else if t.page_text != 0 {
        UseFork::Read
    } else if item_text_id != 0 {
        UseFork::Letter
    } else if t.opens_loot() {
        UseFork::Open
    } else {
        UseFork::Plain
    }
}

/// Pinned `ui_items/feed.rs::item_set_live`; the caller supplies the same current-player
/// spell text inputs used by the template builder, without a copied skill or item store.
pub(crate) fn item_set_live(
    set_id: u32,
    sets: &benilla_formats::ItemSetCatalog,
    names: &super::item_names::ItemNames,
    spells: Option<&super::super::actions::Spells>,
    spell_mods: Option<&super::super::spells::SpellModifiers>,
    skill_lines: Option<&benilla_formats::SkillLineCatalog>,
    caster: TokenCaster<'_>,
    gender: u8,
) -> Option<benilla_ui::script::LiveItemSet> {
    let row = sets.set(set_id)?;
    Some(benilla_ui::script::LiveItemSet {
        view: benilla_ui::script::ItemSetView {
            name: row.name.clone(),
            members: row
                .items
                .iter()
                .map(|&id| {
                    (
                        id,
                        names
                            .name(id, super::super::query_cache::Ask::Read)
                            .map(str::to_owned),
                    )
                })
                .collect(),
            bonuses: Vec::new(),
            required_skill: row.required_skill,
            required_skill_rank: row.required_skill_rank,
            required_skill_name: (row.required_skill != 0)
                .then(|| {
                    skill_lines
                        .and_then(|sl| sl.line(row.required_skill))
                        .map(|l| l.name.clone())
                })
                .flatten(),
        },
        bonuses: row
            .bonuses
            .iter()
            .filter_map(|&(n, spell)| {
                let parts = spell_desc_parts(spells, spell, caster, None, &|| gender, spell_mods)?;
                Some((n, tooltip_text(parts)))
            })
            .collect(),
    })
}
