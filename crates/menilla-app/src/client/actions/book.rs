//! Pinned631 pure spellbook order, rank comparator and slot projection.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::Spells;
use benilla_formats::{SkillLineCatalog, SpellCatalog};
use benilla_ui::script::{SpellSlotView, SpellTabName, SpellTabView};
use std::collections::{BTreeMap, BTreeSet};
const NO_LINE: u32 = 0;
const GENERAL_TAB_ICON: &str = "Interface\\Icons\\Ability_Kick";
/// The 1-based index of `spell_id`'s tab in `tab_lines` (`0x4b2b86 inc edi`), which
/// `SpellBookFrame.lua:81` flashes; `None` for an unbooked spell, the reference's three early
/// returns (`0x4b2911`, `0x4b2944`, `0x4b29c4`).
pub(crate) fn tab_flash_index(
    spell_id: u32,
    tab_lines: &[u32],
    spells: &Spells,
    skill_lines: Option<&SkillLineCatalog>,
    race: u8,
    class: u8,
) -> Option<i64> {
    if !spells
        .catalog
        .get(spell_id)
        .is_some_and(|d| d.in_spellbook())
    {
        return None;
    }
    let tab = skill_lines.map_or(NO_LINE, |c| c.spell_tab(spell_id, race, class));
    let index = tab_lines.iter().position(|&l| l == tab)?;
    Some(index as i64 + 1)
}

/// The book's order: the tabs in `0x4b3040`'s order with the skill line behind each, and the
/// booked spells by slot in `0x4b30c0`'s.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct BookOrder {
    pub(crate) tabs: Vec<SpellTabView>,
    pub(crate) tab_lines: Vec<u32>,
    pub(crate) slots: Vec<u32>,
}

/// The book `known` makes for `race` and `class`: one tab ordering, which the slots' offsets and
/// a learn's tab index both read.
pub(crate) fn book_order(
    known: &BTreeSet<u32>,
    catalog: &SpellCatalog,
    skill_lines: Option<&SkillLineCatalog>,
    race: u8,
    class: u8,
) -> BookOrder {
    let mut by_line: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &spell_id in known {
        // The add-gate (module doc); a spell missing from `Spell.dbc` is dropped too.
        if !catalog.get(spell_id).is_some_and(|d| d.in_spellbook()) {
            continue;
        }
        // The tab after the General collapse; with no skill-line catalog, General.
        let tab = skill_lines
            .map(|c| c.spell_tab(spell_id, race, class))
            .unwrap_or(NO_LINE);
        by_line.entry(tab).or_default().push(spell_id);
    }

    // General first with its fixed icon, named by `GENERAL` when `GetSpellTabInfo` asks, then by
    // `SkillLine.dbc` name; an unresolved line answers no name and no icon (`0x4b3dbd`) and sorts
    // where a line named "General" would.
    let mut lines: Vec<(u32, SpellTabName, Option<String>, Vec<u32>)> = by_line
        .into_iter()
        .map(|(line_id, spell_ids)| {
            let (name, texture) = if line_id == NO_LINE {
                (SpellTabName::General, Some(GENERAL_TAB_ICON.to_string()))
            } else {
                match skill_lines.and_then(|c| c.line(line_id)) {
                    Some(info) => (SpellTabName::Line(info.name.clone()), info.icon.clone()),
                    None => (SpellTabName::Missing, None),
                }
            };
            (line_id, name, texture, spell_ids)
        })
        .collect();
    let sort_name = |n: &SpellTabName| match n {
        SpellTabName::Line(name) => name.clone(),
        SpellTabName::General | SpellTabName::Missing => "General".to_string(),
    };
    lines.sort_by(|a, b| {
        (a.0 != NO_LINE)
            .cmp(&(b.0 != NO_LINE))
            .then(sort_name(&a.1).cmp(&sort_name(&b.1)))
    });

    let mut order = BookOrder::default();
    for (line_id, name, texture, mut spell_ids) in lines {
        order.tab_lines.push(line_id);
        sort_book(&mut spell_ids, |&a| spell_sort_key(catalog, a));
        order.tabs.push(SpellTabView {
            name,
            texture,
            offset: order.slots.len() as u32,
            num_spells: spell_ids.len() as u32,
        });
        order.slots.extend(spell_ids);
    }
    order
}

/// One booked spell's slot off its record: its name, rank and passivity, and its icon, which
/// the melee auto-attack takes from `attack_icon` and a ranged shot from `ranged_icon` where
/// they give one (`0x4b3f8a`, `0x4b3f99`), else the spell's own (`0x4b3fae`). The checked ring,
/// the bar's face and the cooldown are the caller's.
pub(crate) fn slot_view(
    spell_id: u32,
    catalog: &SpellCatalog,
    attack_icon: impl FnOnce() -> Option<String>,
    ranged_icon: impl FnOnce() -> Option<String>,
) -> SpellSlotView {
    let d = catalog.get(spell_id);
    // Keyed on the effect type, as the action bar's substitution is.
    let texture = if d.is_some_and(|d| d.is_melee_auto_attack()) {
        attack_icon().or_else(|| d.and_then(|d| d.icon.clone()))
    } else if d.is_some_and(|d| d.ranged_icon_substitution()) {
        // Without a ranged weapon, or with a thrown one, the spell's own (`0x4e6990`).
        ranged_icon().or_else(|| d.and_then(|d| d.icon.clone()))
    } else {
        d.and_then(|d| d.icon.clone())
    };
    SpellSlotView {
        spell_id,
        name: d.map(|d| d.name.clone()).unwrap_or_default(),
        rank: d.and_then(|d| d.rank.clone()),
        texture,
        passive: d.is_some_and(|d| d.passive),
        current: false,
        cooldown: None,
        // `GetSpellAutocast` answers (nil, nil) for the player book, and a known spell has no
        // packed word.
        autocast: None,
        packed: 0,
        bar_texture: None,
    }
}

/// The book with fixed weapon icons, for the tests of the order and the icons.
#[cfg(test)]
fn build_book(
    known: &BTreeSet<u32>,
    catalog: &SpellCatalog,
    skill_lines: Option<&SkillLineCatalog>,
    race: u8,
    class: u8,
    attack_icon: Option<String>,
    ranged_icon: Option<String>,
) -> (benilla_ui::script::SpellBookState, Vec<u32>) {
    let order = book_order(known, catalog, skill_lines, race, class);
    let slots = order
        .slots
        .iter()
        .map(|&id| slot_view(id, catalog, || attack_icon.clone(), || ranged_icon.clone()))
        .collect();
    (
        benilla_ui::script::SpellBookState {
            tabs: order.tabs,
            slots,
        },
        order.tab_lines,
    )
}

/// One booked spell's place in the comparator `0x4b30c0` sorts a book with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BookKey {
    name: String,
    /// `ParseSpellRank`'s answer ([`parse_spell_rank`]).
    number: u32,
    rank: String,
}

/// The key of the spell `spell_id`: [`spell_sort_key_of`] over its record.
fn spell_sort_key(catalog: &SpellCatalog, spell_id: u32) -> BookKey {
    let d = catalog.get(spell_id);
    spell_sort_key_of(
        d.map(|d| d.name.as_str()).unwrap_or_default(),
        d.and_then(|d| d.rank.as_deref()),
        d.map_or(0, |d| d.spell_level),
    )
}

/// [`spell_sort_key`] over a resolved `(name, rank, spell level)`, shared with the pet book:
/// `0x4b2fd0` sorts both books with `0x4b30c0`.
pub(crate) fn spell_sort_key_of(name: &str, rank: Option<&str>, spell_level: u32) -> BookKey {
    let rank = rank.unwrap_or_default();
    BookKey {
        name: name.to_string(),
        number: parse_spell_rank(rank, spell_level),
        rank: rank.to_string(),
    }
}

/// `ParseSpellRank` (`0x4b3c30`): the rank string's digits accumulate (`0x4b3c60`-`0x4b3c78`),
/// zeros and non-digits before the first nonzero one are skipped, and the number is returned at the
/// first non-digit after it (`0x4b3c7e`-`0x4b3c80`) or the string's end; 0 returns the spell's
/// level (`record+0x74`, `0x4b3c94`).
fn parse_spell_rank(rank: &str, spell_level: u32) -> u32 {
    let mut number = 0u32;
    for byte in rank.bytes() {
        if byte.is_ascii_digit() {
            number = number.wrapping_mul(10).wrapping_add(u32::from(byte - b'0'));
        } else if number != 0 {
            return number;
        }
    }
    if number != 0 {
        number
    } else {
        spell_level
    }
}

/// `0x4b30c0` past its skill-line test: the names (`0x4b3143`), then the two parsed numbers where
/// both are nonzero (`0x4b315c`-`0x4b3164`), which equal compare equal, else the rank strings
/// (`0x4b3193`).
pub(crate) fn book_cmp(a: &BookKey, b: &BookKey) -> std::cmp::Ordering {
    a.name.cmp(&b.name).then_with(|| {
        if a.number != 0 && b.number != 0 {
            a.number.cmp(&b.number)
        } else {
            a.rank.cmp(&b.rank)
        }
    })
}

/// `items` in [`book_cmp`] order, by the CRT `qsort` the book sort runs (`0x4b2fd0` →
/// `0x73f727`): the comparator is no total order where one spell parses to 0 (a rank and a level
/// both 0), so where such spells land is the quicksort's.
pub(crate) fn sort_book<T>(items: &mut Vec<T>, key: impl Fn(&T) -> BookKey) {
    let mut keyed: Vec<(BookKey, T)> = items.drain(..).map(|t| (key(&t), t)).collect();
    benilla_ui::crt::qsort(&mut keyed, |a, b| book_cmp(&a.0, &b.0) as i32);
    items.extend(keyed.into_iter().map(|(_, t)| t));
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::SpellDisplay;
    use benilla_ui::script::SpellBookState;
    use std::collections::HashMap;

    /// `ParseSpellRank` (`0x4b3c30`): zeros are digits that add nothing and a non-digit ends the
    /// number only once it is nonzero; a rank that parses to 0 takes the spell's level.
    #[test]
    fn parse_spell_rank_skips_zeros_and_falls_back_to_the_level() {
        assert_eq!(parse_spell_rank("Rank 1", 9), 1);
        assert_eq!(parse_spell_rank("Rank 10", 9), 10);
        assert_eq!(parse_spell_rank("Rank 05", 9), 5);
        assert_eq!(parse_spell_rank("Rank 0, 3", 9), 3, "past a zero run");
        assert_eq!(
            parse_spell_rank("1a2", 9),
            1,
            "the first nonzero run ends at a non-digit"
        );
        assert_eq!(parse_spell_rank("", 9), 9);
        assert_eq!(parse_spell_rank("Apprentice", 9), 9);
        assert_eq!(parse_spell_rank("Rank 0", 9), 9);
    }

    /// `0x4b30c0` compares the numbers only where both are nonzero, else the rank strings.
    #[test]
    fn same_name_spells_sort_by_level_where_the_rank_has_no_number() {
        let key = |rank: &str, level| spell_sort_key_of("Summon", Some(rank), level);
        let (apprentice, journeyman) = (key("Apprentice", 5), key("Journeyman", 3));
        assert!(
            book_cmp(&journeyman, &apprentice).is_lt(),
            "by level, not by string"
        );
        // Equal numbers are equal, whatever the strings.
        assert!(book_cmp(&key("Rank 2", 0), &key("Rang 2", 0)).is_eq());
        // A zero on either side compares the strings.
        assert!(book_cmp(&key("Apprentice", 0), &key("Journeyman", 9)).is_lt());
        assert!(book_cmp(&key("Rank 2", 0), &key("Rank 10", 0)).is_lt());

        let mut map = HashMap::new();
        for (id, rank, level) in [(1, "Apprentice", 5), (2, "Journeyman", 3), (3, "Expert", 8)] {
            let mut d = spell("Summon", Some(rank), 0);
            d.spell_level = level;
            map.insert(id, d);
        }
        let catalog = SpellCatalog::from_displays(map);
        let known: BTreeSet<u32> = [1, 2, 3].into_iter().collect();
        let book = build_book(&known, &catalog, None, 1, 1, None, None).0;
        assert_eq!(
            book.slots.iter().map(|s| s.spell_id).collect::<Vec<_>>(),
            [2, 1, 3]
        );
    }

    /// A minimal `SpellDisplay`: `attributes` drives the gate, `rank` the sort.
    fn spell(name: &str, rank: Option<&str>, attributes: u32) -> SpellDisplay {
        SpellDisplay {
            name: name.into(),
            rank: rank.map(Into::into),
            attributes,
            passive: attributes & 0x40 != 0,
            ..Default::default()
        }
    }

    /// With no skill-line catalog every booked spell is in General, index 1 (`0x4b2b86 inc edi`).
    #[test]
    fn the_flash_index_is_one_based_into_the_published_tab_strip() {
        let mut map = HashMap::new();
        map.insert(133, spell("Fireball", Some("Rank 2"), 0x10000));
        map.insert(668, spell("Language: Common", None, 0x80)); // DO_NOT_DISPLAY
        map.insert(818, spell("Cooking", None, 0x20)); // IS_TRADESKILL
        let mut castbar = spell("Some Castbar Spell", None, 0);
        castbar.cast_ui = 2;
        map.insert(1234, castbar);
        let catalog = SpellCatalog::from_displays(map);
        let known: BTreeSet<u32> = [133, 668, 818, 1234].into_iter().collect();
        let (book, tab_lines) = build_book(&known, &catalog, None, 1, 1, None, None);
        assert_eq!(
            tab_lines.len(),
            book.tabs.len(),
            "one line id per published tab"
        );
        assert_eq!(tab_lines, vec![NO_LINE], "General is the only tab here");

        let spells = Spells {
            catalog,
            ..Spells::empty_for_tests()
        };
        assert_eq!(
            tab_flash_index(133, &tab_lines, &spells, None, 1, 1),
            Some(1),
            "a booked spell flashes its tab, 1-based"
        );

        // The reference's three returns before `0x4b2b92`, the book add-gate.
        for (id, why) in [
            (668u32, "DO_NOT_DISPLAY returns at 0x4b2911"),
            (818, "IS_TRADESKILL returns at 0x4b2944"),
            (1234, "castUI > 0 returns at 0x4b29c4"),
        ] {
            assert_eq!(
                tab_flash_index(id, &tab_lines, &spells, None, 1, 1),
                None,
                "{why}"
            );
        }

        assert_eq!(
            tab_flash_index(99999, &tab_lines, &spells, None, 1, 1),
            None,
            "an id with no Spell.dbc record flashes nothing"
        );
    }

    /// Shown spells sort name then rank, and General takes the fixed name and icon.
    #[test]
    fn build_book_gates_hidden_spells_and_pins_general() {
        let mut map = HashMap::new();
        map.insert(133, spell("Fireball", Some("Rank 2"), 0x10000));
        map.insert(145, spell("Fireball", Some("Rank 1"), 0x10000)); // out-of-order rank
        map.insert(2136, spell("Fire Blast", Some("Rank 1"), 0x0));
        map.insert(668, spell("Language: Common", None, 0x80)); // DO_NOT_DISPLAY
        map.insert(818, spell("Cooking", None, 0x20)); // IS_TRADESKILL
        let catalog = SpellCatalog::from_displays(map);
        let known: BTreeSet<u32> = [133, 145, 2136, 668, 818].into_iter().collect();

        // No skill-line catalog: every shown spell lands in General.
        let book = build_book(&known, &catalog, None, 1, 1, None, None).0;

        assert_eq!(book.tabs.len(), 1);
        assert_eq!(book.tabs[0].name, SpellTabName::General);
        assert_eq!(book.tabs[0].texture.as_deref(), Some(GENERAL_TAB_ICON));
        assert_eq!(book.tabs[0].num_spells, 3);
        let order: Vec<(&str, Option<&str>)> = book
            .slots
            .iter()
            .map(|s| (s.name.as_str(), s.rank.as_deref()))
            .collect();
        assert_eq!(
            order,
            vec![
                ("Fire Blast", Some("Rank 1")),
                ("Fireball", Some("Rank 1")),
                ("Fireball", Some("Rank 2")),
            ]
        );
    }

    /// Keyed on `Effect[0] == SPELL_EFFECT_ATTACK`, not the id; `None` keeps the spell's icon.
    #[test]
    fn build_book_attack_shows_the_resolved_icon_by_effect() {
        const ATTACK: u32 = 6603;
        let mut attack = spell("Attack", None, 0x10);
        attack.icon = Some("Interface\\Icons\\Temp".into()); // the real DBC placeholder
        attack.effects[0] = 78; // SPELL_EFFECT_ATTACK
        let catalog = SpellCatalog::from_displays(HashMap::from([(ATTACK, attack)]));
        let known: BTreeSet<u32> = [ATTACK].into_iter().collect();

        // The feed's resolved icon, the weapon or Spell-Reset, wins over Temp.
        for resolved in [
            "Interface\\Icons\\INV_Sword_04",
            "Interface\\Buttons\\Spell-Reset",
        ] {
            let book = build_book(&known, &catalog, None, 1, 1, Some(resolved.into()), None).0;
            assert_eq!(book.slots.len(), 1);
            assert_eq!(book.slots[0].spell_id, ATTACK);
            assert_eq!(book.slots[0].texture.as_deref(), Some(resolved));
        }

        // No character: the spell's own icon.
        let bare = build_book(&known, &catalog, None, 1, 1, None, None).0;
        assert_eq!(
            bare.slots[0].texture.as_deref(),
            Some("Interface\\Icons\\Temp")
        );
    }

    /// Both bits (`Attributes & 0x2`, `AttributesEx2 & 0x20`) substitute; Throw's `0x2` alone
    /// does not, and without a weapon the spell keeps its own icon, never Spell-Reset (`0x4e6990`).
    #[test]
    fn build_book_ranged_shots_borrow_the_ranged_weapon_icon() {
        const AUTO_SHOT: u32 = 75;
        const THROW: u32 = 2764;
        let mut auto_shot = spell("Auto Shot", None, 0x2);
        auto_shot.icon = Some("Interface\\Icons\\Ability_AutoShot".into());
        auto_shot.attributes_ex2 = 0x20;
        let mut throw = spell("Throw", None, 0x2);
        throw.icon = Some("Interface\\Icons\\Ability_Throw".into());
        let catalog =
            SpellCatalog::from_displays(HashMap::from([(AUTO_SHOT, auto_shot), (THROW, throw)]));
        let known: BTreeSet<u32> = [AUTO_SHOT, THROW].into_iter().collect();

        let bow = "Interface\\Icons\\INV_Weapon_Bow_02";
        let book = build_book(&known, &catalog, None, 1, 1, None, Some(bow.into())).0;
        let icon_of = |b: &SpellBookState, id: u32| {
            b.slots
                .iter()
                .find(|s| s.spell_id == id)
                .and_then(|s| s.texture.clone())
        };
        assert_eq!(icon_of(&book, AUTO_SHOT).as_deref(), Some(bow));
        assert_eq!(
            icon_of(&book, THROW).as_deref(),
            Some("Interface\\Icons\\Ability_Throw"),
            "ranged-slot alone (no auto-repeat bit) keeps the spell icon"
        );

        // No ranged weapon: Auto Shot keeps its own icon.
        let bare = build_book(&known, &catalog, None, 1, 1, None, None).0;
        assert_eq!(
            icon_of(&bare, AUTO_SHOT).as_deref(),
            Some("Interface\\Icons\\Ability_AutoShot")
        );
    }
}
