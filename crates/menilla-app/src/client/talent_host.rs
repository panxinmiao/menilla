//! Talent and skill progression, reading the player's current server-owned descriptors.
use benilla_formats::{Talent, TalentCatalog, TalentTabInfo};
use benilla_protocol::{
    messages::{PlayerSkillSlot, PLAYER_SKILL_SLOTS},
    ObjectFields,
};
use benilla_ui::script::{
    live::LiveAsk, CharacterPoints, LiveReader, ScriptCall, SkillCall, SkillEntry, SkillLinesNow,
    SkillSlotWords, SkillWords, SkillsState, SpellViewQuery, TalentAt, TalentCall, TalentCount,
    TalentPrereqView, TalentReq, TalentTabView, TalentTabs, TalentView, UiScript,
};
use menilla_session::ClientCommand;

use super::{ClientCatalogs, ClientHost, SharedState};

mod field;
mod spell_tooltip;
#[cfg(test)]
mod tests;

pub(super) use field::{field_notices, FieldNotice};

fn player(shared: &SharedState) -> Option<&ObjectFields> {
    shared
        .objects
        .object(shared.objects.active_player()?)
        .map(|o| &o.fields)
}

fn points(player: Option<&ObjectFields>) -> (u32, u32) {
    player.map_or((0, 0), |fields| {
        (
            fields.player_talent_points().unwrap_or(0),
            fields.player_free_professions().unwrap_or(0),
        )
    })
}

struct Inputs<'a> {
    catalog: &'a TalentCatalog,
    spells: &'a benilla_formats::SpellCatalog,
    known: Known<'a>,
    fields: &'a ObjectFields,
}

impl Inputs<'_> {
    fn tabs(&self) -> Vec<&TalentTabInfo> {
        self.catalog.tabs_for_class(
            self.fields.unit_race().unwrap_or(0),
            self.fields.unit_class().unwrap_or(0),
        )
    }
}

struct Reader<'a>(&'a ClientHost);

impl LiveReader for Reader<'_> {
    fn read_live(&mut self, ask: &mut LiveAsk<'_>) -> bool {
        self.0.progression_read_live(ask)
    }
}

pub(super) fn seed_vm(script: &mut UiScript, catalogs: &ClientCatalogs) {
    if let Some(tiers) = &catalogs.skill_tiers {
        script.set_skill_tiers(tiers.tiers());
    }
}

impl ClientHost {
    pub(super) fn progression_call(&self, call: &ScriptCall) -> bool {
        let command = match *call {
            ScriptCall::Talent(TalentCall::Learn { talent_id, rank }) => {
                ClientCommand::LearnTalent { talent_id, rank }
            }
            ScriptCall::Skill(SkillCall::Abandon(skill_id)) => {
                ClientCommand::UnlearnSkill { skill_id }
            }
            _ => return false,
        };
        let _ = self.shared.borrow().commands.send(command);
        true
    }

    pub(super) fn progression_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        let shared = self.shared.borrow();
        let fields = player(&shared);
        let inputs = || {
            Some(Inputs {
                catalog: self.catalogs.talents.as_ref()?,
                spells: &self.catalogs.spells.as_ref()?.catalog,
                known: Known {
                    spells: &shared.action_state.book.spells,
                    lines: self.catalogs.skill_lines.as_ref(),
                },
                fields: fields?,
            })
        };
        ask.answer(|_: &TalentTabs| {
            let i = inputs()?;
            Some(
                i.tabs()
                    .into_iter()
                    .map(|tab| tab_view(tab, tab_spent(i.catalog, tab.id, i.known)))
                    .collect(),
            )
        }) || ask.answer(|q: &TalentCount| {
            let i = inputs()?;
            Some(
                i.tabs()
                    .get(q.0)
                    .map_or(0, |tab| i.catalog.talents_in_tab(tab.id).len()),
            )
        }) || ask.answer(|q: &TalentAt| {
            let i = inputs()?;
            let tabs = i.tabs();
            let Some(&tab) = tabs.get(q.0) else {
                return Some(None);
            };
            let Some(t) = i.catalog.talents_in_tab(tab.id).get(q.1) else {
                return Some(None);
            };
            let spent = tab_spent(i.catalog, tab.id, i.known);
            Some(Some(talent_view(
                i.catalog,
                tab,
                t,
                spent,
                i.known,
                i.spells,
                points(fields),
            )))
        }) || ask.answer(|_: &CharacterPoints| Some(points(fields)))
            || ask.answer(|q: &SpellViewQuery| {
                spell_tooltip::view(q, &shared, &self.catalogs, fields)
            })
            || ask.answer(|_: &SkillLinesNow| {
                let fields = fields?;
                let catalog = self.catalogs.skill_lines.as_ref()?;
                let race = fields.unit_race().unwrap_or(0);
                let class = fields.unit_class().unwrap_or(0);
                let level = fields.unit_level().unwrap_or(0);
                let entries = (0..PLAYER_SKILL_SLOTS)
                    .filter_map(|i| fields.player_skill(i))
                    .filter_map(|slot| skills_row(&slot, catalog, race, class, level))
                    .collect();
                Some(SkillsState { entries })
            })
            || ask.answer(|q: &SkillWords| {
                let fields = fields?;
                Some(
                    (0..PLAYER_SKILL_SLOTS)
                        .filter_map(|i| fields.player_skill(i))
                        .find(|s| u32::from(s.skill_id) == q.0)
                        .map(|s| SkillSlotWords {
                            value: u32::from(s.value),
                            max: u32::from(s.max),
                            temp_bonus: i32::from(s.temp_bonus),
                            perm_bonus: i32::from(s.perm_bonus),
                            step: u32::from(s.step),
                        }),
                )
            })
    }

    pub(super) fn progression_world_enter(&mut self, script: &mut UiScript) {
        self.rebuild_skill_rows(script);
    }

    fn rebuild_skill_rows(&mut self, script: &mut UiScript) {
        script.reading(&mut Reader(self), UiScript::rebuild_skills);
        script.signal_point(self);
    }
}

// Adapted from pinned Benilla ui_talent.rs and ui_char.rs.
// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
/// Known spells, including higher ranks reached through SkillLineAbility.
#[derive(Clone, Copy)]
struct Known<'a> {
    spells: &'a std::collections::BTreeSet<u32>,
    lines: Option<&'a benilla_formats::SkillLineCatalog>,
}

impl Known<'_> {
    /// `KnowsSpell(id) || KnowsHigherRank(id)` (`0x4f32df`, `0x4f32f5`).
    fn has_rank(self, id: u32) -> bool {
        self.spells.contains(&id)
            || self
                .lines
                .is_some_and(|l| l.higher_rank_known(id, self.spells))
    }
}

/// A talent's rank: the highest rank whose spell, or a later rank of it, is known
/// (`0x4f32c8`-`0x4f330d`), so a talent spell a trainer later ranked up past (vmangos
/// `Player::learnSpell` supersedes the lower rank) still counts.
fn rank_of(t: &Talent, known: Known<'_>) -> u32 {
    t.ranks
        .iter()
        .enumerate()
        .filter(|(_, &s)| s != 0 && known.has_rank(s))
        .map(|(i, _)| i as u32 + 1)
        .max()
        .unwrap_or(0)
}

/// A tab's points spent (`+4`): the ranks of its talents off the known spells.
fn tab_spent(catalog: &TalentCatalog, tab_id: u32, known: Known<'_>) -> u32 {
    catalog
        .talents_in_tab(tab_id)
        .iter()
        .map(|t| rank_of(t, known))
        .sum()
}

/// `GetTalentTabInfo`'s row of `tab`, `spent` its points.
fn tab_view(tab: &benilla_formats::TalentTabInfo, spent: u32) -> TalentTabView {
    TalentTabView {
        name: tab.name.clone(),
        background: tab.background.clone(),
        points_spent: spent,
        texture: tab.icon.clone(),
    }
}

/// One talent of `tab` as `GetTalentInfo`, `GetTalentPrereqs` and the tooltip read it, `spent` the
/// tab's points and `points` the player's two counters.
fn talent_view(
    catalog: &TalentCatalog,
    tab: &benilla_formats::TalentTabInfo,
    t: &Talent,
    spent: u32,
    known: Known<'_>,
    spells: &benilla_formats::SpellCatalog,
    points: (u32, u32),
) -> TalentView {
    let rank = rank_of(t, known);
    let max_rank = t.max_rank();
    let display_spell = t.ranks[rank.max(1) as usize - 1];
    let next_spell = if rank > 0 && rank < max_rank {
        t.ranks[rank as usize]
    } else {
        0
    };
    let d = spells.get(display_spell);
    // `meetsPrereq` is the `requiredSpell` check alone (`GetTalentInfo` `0x4f3200`).
    let meets_prereq = t.required_spell == 0 || known.spells.contains(&t.required_spell);
    // `0x52b390`'s lines, in its order, for an unlearned talent alone (`0x52e887`, `0x52b246`):
    // each prerequisite below its rank (`0x52b3f0`-`0x52b4e5`), the tab points its tier needs
    // (`0x52b4ee`-`0x52b591`), then an unknown required spell (`0x52b5af`-`0x52b636`). Each line
    // clears the all-met flag it returns; a learned talent keeps the builder's 1 (`0x52e75b`).
    let mut reqs = Vec::new();
    let mut all_met = true;
    let mut prereqs = Vec::new();
    // The three slots in order, an empty or unknown id skipped (`0x52b3f0`-`0x52b418`).
    for (&id, &need0) in t.prereq_talents.iter().zip(&t.prereq_ranks) {
        let Some(p) = (id != 0).then(|| catalog.talent(t.tab, id)).flatten() else {
            continue;
        };
        let need = need0 + 1;
        let learnable = rank_of(p, known) >= need;
        prereqs.push(TalentPrereqView {
            tier: p.row + 1,
            column: p.col + 1,
            learnable,
        });
        if !learnable && rank == 0 {
            all_met = false;
            // The name is the last rank spell the scan from the needed rank read
            // (`0x52b430`-`0x52b466`); none, or no record, adds no line (`0x52b484`).
            let scanned = p
                .ranks
                .get(need0 as usize..)
                .and_then(|r| r.iter().take_while(|&&s| s != 0).last());
            if let Some(d) = scanned.and_then(|&s| spells.get(s)) {
                reqs.push(TalentReq::Prereq {
                    rank: need,
                    name: d.name.clone(),
                });
            }
        }
    }
    // The tier gate reads the tab's own spent sum.
    if rank == 0 && t.row * 5 > spent {
        all_met = false;
        reqs.push(TalentReq::Tier {
            points: t.row * 5,
            tab: tab.name.clone(),
        });
    }
    // The item tooltip's `ITEM_REQ_SKILL`, not the `LOCKED_WITH_*` or `SPELL_FAILED_*` keys that
    // read the same in enUS. A spell with no record adds no line and leaves the flag (`0x52b5f1`).
    if rank == 0 && !meets_prereq {
        if let Some(req) = spells.get(t.required_spell) {
            all_met = false;
            reqs.push(TalentReq::Spell {
                name: req.name.clone(),
            });
        }
    }
    // The green hint needs the flag, points left and a rank below the maximum (`0x52b31b` in
    // `0x52b0a0`, `0x52f735` in `0x52e610`); the frame's gold, green and gray come from the stock
    // Lua.
    let learnable = all_met && rank < max_rank && points.0 > 0;
    TalentView {
        talent_id: t.id,
        name: d.map(|d| d.name.clone()).unwrap_or_default(),
        texture: d.and_then(|d| d.icon.clone()),
        tier: t.row + 1,
        column: t.col + 1,
        rank,
        max_rank,
        exceptional: t.exceptional,
        meets_prereq,
        prereqs,
        display_spell,
        next_spell,
        reqs,
        learnable,
    }
}

/// One skill slot as a Skills-tab row, or `None` where the reference's list build (`0x4d2cb0`)
/// skips it; the checks run in that build's order.
fn skills_row(
    slot: &PlayerSkillSlot,
    catalog: &benilla_formats::SkillLineCatalog,
    race: u8,
    class: u8,
    level: u32,
) -> Option<SkillEntry> {
    if slot.skill_id == 0 {
        return None;
    }
    let id = u32::from(slot.skill_id);
    let line = catalog.line(id)?;
    let rc = catalog.race_class(id, race, class)?;
    // The category row must exist; no category filters, `Not Displayed` (12) included.
    let (category_name, category_order) = catalog.category(line.category_id)?;
    // Flag `0x2` hides `Dual Wield`, the racials, the mount lines and `GENERIC (DND)`.
    if rc.hidden() {
        return None;
    }
    // An untrained line shows only where the flags admit it at this level.
    if slot.value == 0 && !rc.displays_untrained(level) {
        return None;
    }
    Some(SkillEntry {
        skill_id: id,
        name: line.name.clone(),
        value: u32::from(slot.value),
        max: u32::from(slot.max),
        temp_bonus: i32::from(slot.temp_bonus),
        perm_bonus: i32::from(slot.perm_bonus),
        min_level: rc.min_level,
        cost_index: rc.cost_index,
        category_id: line.category_id,
        category_name: category_name.to_string(),
        category_order,
        description: line.description.clone(),
        // The unlearnable bit and a nonzero skill step (`0x4d3953`).
        abandonable: slot.step != 0 && rc.unlearnable(),
        mono: rc.mono(),
        step: u32::from(slot.step),
        flags: rc.flags,
        tier_id: rc.tier_id,
    })
}
