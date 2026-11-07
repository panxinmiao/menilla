//! Pinned631 item requirement facts, read from the held player and lists.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{
    actions::{PlayerActions, Spells},
    host::SharedState,
    reputations::Reputations,
    ClientCatalogs,
};
use benilla_protocol::ObjectFields;
use benilla_ui::script::{
    live::LiveAsk, DualWieldQuery, KnowsSpellQuery, LockOpenersQuery, PlayerReqState,
    ProficiencyQuery, RepRankQuery, ReqHead, ReqHeadQuery, ReqSkillQuery, SkinningQuery,
};
use std::collections::HashMap;
pub(crate) struct ReqInputs<'a> {
    pub(crate) proficiencies: &'a HashMap<u32, u32>,
    pub(crate) factions: Option<&'a benilla_formats::FactionCatalog>,
    pub(crate) reputations: &'a Reputations,
    pub(crate) actions: &'a PlayerActions,
    pub(crate) spells: Option<&'a Spells>,
    pub(crate) skinning: Option<u32>,
    pub(crate) skill_lines: Option<&'a benilla_formats::SkillLineCatalog>,
}
pub(crate) fn skill_value(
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
pub(crate) fn player_req_state(store: &ObjectFields, inputs: &ReqInputs) -> PlayerReqState {
    let mut skills = HashMap::new();
    for slot in 0..benilla_protocol::messages::PLAYER_SKILL_SLOTS {
        let Some(s) = store.player_skill(slot) else {
            continue;
        };
        if s.skill_id != 0 {
            // The requirement checks (`0x5eaae0`, `0x5ea930`) read the value plus the permanent
            // bonus, never the temporary one; the bonus is never negative in live data.
            skills.insert(
                u32::from(s.skill_id),
                u32::from(s.value).saturating_add_signed(i32::from(s.perm_bonus)),
            );
        }
    }
    let race = store.unit_race().unwrap_or(0);
    let class = store.unit_class().unwrap_or(0);
    let mut rep_ranks = HashMap::new();
    if let Some(cat) = inputs.factions {
        for (id, info) in cat.reputation_factions() {
            let standing =
                usize::try_from(info.rep_index).map_or(0, |i| inputs.reputations.standing(i));
            rep_ranks.insert(
                id,
                benilla_formats::reputation_rank(info.base_for(race, class) + standing),
            );
        }
    }
    let can_dual_wield = inputs.actions.knows_dual_wield(inputs.spells);
    // The skinnable line's value (`0x529f06`-`0x529f58`): the latched spell's first `SKINNING`
    // effect, its points at the player's skill in the spell's line, kept only above 0.
    let skinning = inputs
        .skinning
        .and_then(|id| {
            let d = inputs.spells?.catalog.get(id)?;
            let e = d
                .effects
                .iter()
                .position(|&e| e == benilla_formats::SPELL_EFFECT_SKINNING)?;
            let catalog = inputs.skill_lines;
            let skill = skill_value(Some(store), catalog, id);
            Some(d.effect_points_int(e, skill))
        })
        .filter(|&v| v > 0);
    PlayerReqState {
        level: store.unit_level().unwrap_or(0),
        class_id: u32::from(class),
        race_id: u32::from(race),
        skills,
        proficiency: inputs.proficiencies.clone(),
        rep_ranks,
        can_dual_wield,
        honor_rank: store.player_honor_rank().unwrap_or(0),
        pvp_medals: store.player_pvp_medals().unwrap_or(0),
        skinning,
    }
}
pub(crate) fn state(s: &SharedState, c: &ClientCatalogs) -> Option<PlayerReqState> {
    let me = &s.objects.object(s.objects.active_player()?)?.fields;
    Some(player_req_state(
        me,
        &ReqInputs {
            proficiencies: &s.inventory.proficiencies,
            factions: Some(&c.factions),
            reputations: &s.reputations,
            actions: &s.action_state.book,
            spells: c.spells.as_ref(),
            skinning: s.action_state.learned.skinning,
            skill_lines: c.skill_lines.as_ref(),
        },
    ))
}
pub(crate) fn answer(s: &SharedState, c: &ClientCatalogs, ask: &mut LiveAsk<'_>) -> bool {
    if ask.answer(|q: &KnowsSpellQuery| Some(s.action_state.book.has(q.0))) {
        return true;
    }
    let player = s
        .objects
        .active_player()
        .and_then(|g| s.objects.object(g))
        .map(|o| &o.fields);
    if ask.answer(|_: &ReqHeadQuery| {
        Some(player.map(|p| ReqHead {
            level: p.unit_level().unwrap_or(0),
            class_id: u32::from(p.unit_class().unwrap_or(0)),
            race_id: u32::from(p.unit_race().unwrap_or(0)),
            honor_rank: p.player_honor_rank().unwrap_or(0),
            pvp_medals: p.player_pvp_medals().unwrap_or(0),
        }))
    }) {
        return true;
    }
    let req = state(s, c);
    ask.answer(|q: &ReqSkillQuery| Some(req.as_ref()?.skills.get(&q.0).copied()))
        || ask.answer(|q: &ProficiencyQuery| Some(req.as_ref()?.proficiency.get(&q.0).copied()))
        || ask.answer(|q: &RepRankQuery| {
            Some(req.as_ref()?.rep_ranks.get(&q.0).copied().unwrap_or(0))
        })
        || ask.answer(|_: &DualWieldQuery| Some(req.as_ref()?.can_dual_wield))
        || ask.answer(|_: &SkinningQuery| Some(req.as_ref()?.skinning))
        || ask.answer(|_: &LockOpenersQuery| {
            Some(player.map(|p| {
                super::lock_openers::lock_openers(
                    &s.action_state.book.openers,
                    c.spells.as_ref().map(|sp| &sp.catalog),
                    &|id| skill_value(Some(p), c.skill_lines.as_ref(), id),
                    super::stack_counts(p, &s.objects).into_keys().collect(),
                )
            }))
        })
}
