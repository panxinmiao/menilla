use super::super::{casting_inventory::CastingInventory, query_cache::Ask};
use super::{
    law::{
        category, service_description_waiting, service_group, service_icon_waiting, service_kind,
        service_tooltip, ServiceText,
    },
    TrainerOpen, TRAINER_TYPE_MOUNT,
};
use benilla_formats::{
    ItemDisplayCatalog, LearnEffect, SkillLineCatalog, SpellCatalog, SPELL_EFFECT_LEARN_PET_SPELL,
    SPELL_EFFECT_LEARN_SPELL, SPELL_EFFECT_SKILL_STEP,
};
use benilla_protocol::messages::TrainerSpell;
use benilla_ui::script::{
    TrainerAbilityReq, TrainerService, TrainerServiceLive, TrainerSkillReq, TrainerState,
    TRAINER_GROUP_KNOWN,
};
use std::collections::BTreeSet;

/// The log line for a `SMSG_TRAINER_BUY_FAILED` code. The 1.12 client shows the player nothing:
/// its handler (`0x5e5f10`, registered at `0x5e3291`) prints these strings (`0x8604bc`,
/// `0x860494`, `0x860464`) to the developer console (`0x63cd00`) from its arms (`0x5e5f95`,
/// `0x5e5fb8`, `0x5e5fdc`), and `BuyTrainerService` (`0x4da210`) tests nothing before sending.
pub(super) fn train_error_log_line(code: u32) -> &'static str {
    use benilla_protocol::messages::train_fail;
    match code {
        train_fail::NOT_ENOUGH_MONEY => "Not enough money for trainer service",
        train_fail::NOT_ENOUGH_SKILL => "Not enough skill points for trainer service",
        _ => "Trainer service unavailable",
    }
}

/// The spellbooks `GetTrainerServiceAbilityReq` asks (`0x4d9850`-`0x4d9882`): the player's, and for
/// a `LEARN_PET_SPELL` service the unit `UNIT_FIELD_SUMMON` names, `None` when no such object is
/// streamed. `IsSpellKnown` reads a unit's book only as the pet bar's unit (`0x60c77a`-`0x60c790`),
/// so any other summon's is empty.
pub(super) struct ReqBooks<'a> {
    pub(super) player: &'a BTreeSet<u32>,
    pub(super) pet: Option<&'a BTreeSet<u32>>,
    /// The player's race and class, which index the taught spell's line (`0x60c920` →
    /// `0x6de040`).
    pub(super) race_class: (u8, u8),
    /// The player's `PLAYER_SKILL_INFO` slots, `Some` while the player object exists: the skill
    /// requirement scans them by line (`0x4d94d6`-`0x4d9524`), and the skill-line name needs the
    /// player (`0x4d91fd`-`0x4d921c`).
    pub(super) skills: Option<&'a [benilla_protocol::messages::PlayerSkillSlot]>,
}

/// `GetTrainerServiceSkillReq`'s flag (`0x4d94d6`-`0x4d9575`): 1 unless the requirement names a
/// line with a row and the player's first slot for it, its value plus the permanent bonus (added
/// only to a nonzero value), falls short of the required value; no player, no requirement and an
/// unknown line keep the default 1 (`0x4d945a`, `0x4d95bc`).
fn skill_req_met(
    wire: &TrainerSpell,
    skill_lines: Option<&SkillLineCatalog>,
    books: &ReqBooks,
) -> bool {
    let Some(slots) = books.skills else {
        return true;
    };
    if wire.req_skill == 0
        || wire.req_skill_value == 0
        || !skill_lines.is_none_or(|c| c.line(wire.req_skill).is_some())
    {
        return true;
    }
    let total = slots
        .iter()
        .find(|s| u32::from(s.skill_id) == wire.req_skill)
        .map_or(0, |s| match s.value {
            0 => 0,
            v => u32::from(v) + u32::from(s.perm_bonus as u16),
        });
    total >= wire.req_skill_value
}

/// `GetTrainerServiceSkillLine`'s name (`0x4d91dc`-`0x4d92c5`), needing the player: the line of
/// `FindSkillLineAbility(spell, race, class)` on the spell the first learn effect (`0x24` or
/// `0x39`) teaches, else on the sent spell, whose miss goes on to the same lookup on the spell
/// numbered by the sent record's third `EffectMiscValue`, the dword before the trigger array
/// that an index of -1 reads (`0x4d9261`).
fn skill_line_name(
    wire_spell: u32,
    spells: &SpellCatalog,
    skill_lines: Option<&SkillLineCatalog>,
    books: &ReqBooks,
) -> Option<String> {
    books.skills?;
    let lines = skill_lines?;
    let (race, class) = books.race_class;
    let d = spells.get(wire_spell)?;
    let named = |spell: u32| {
        spells.get(spell)?;
        let line = lines.spell_to_line(spell, race, class)?;
        lines.line(line).map(|l| l.name.clone())
    };
    let learn = (0..3).find(|&i| {
        matches!(
            d.effects[i],
            SPELL_EFFECT_LEARN_SPELL | SPELL_EFFECT_LEARN_PET_SPELL
        )
    });
    match learn {
        Some(i) => named(d.effect_trigger_spell[i]),
        None => {
            named(wire_spell).or_else(|| u32::try_from(d.effect_misc_value[2]).ok().and_then(named))
        }
    }
}

/// Resolve one wire [`TrainerSpell`] into the Lua [`TrainerService`]; `books` colour each
/// prerequisite ability.
fn resolve_service(
    wire: &TrainerSpell,
    trainer_type: u32,
    spells: &SpellCatalog,
    skill_lines: Option<&SkillLineCatalog>,
    books: &ReqBooks,
    icons: Option<&ItemDisplayCatalog>,
    items: &CastingInventory,
    ask: Ask<'_>,
    text: &ServiceText,
    // The VM's own `GlobalStrings.lua`, for the group header labels, and its `GetText`.
    strings: benilla_ui::strings::Strings<'_>,
) -> TrainerService {
    let get = &|key: &str| strings.global(key);
    // `taught` feeds only the group key (`0x4d7c60`); the name and subtext are the wire wrapper's
    // own columns (`0x4d8aa0`, `0x4d8b50`), which differ from the taught spell's on every
    // profession-learn row. The wrapper stays the buy id.
    let taught = spells.learned_spell(wire.spell).unwrap_or(wire.spell);
    let display = spells.get(wire.spell);
    let cat = category(wire.state);
    // The flag compares the player's skill value itself, whatever the row's colour (`0x4d9570`).
    let skill_met = skill_req_met(wire, skill_lines, books);
    // A zero line or value, a line `SkillLine.dbc` lacks and no player are all the miss
    // `nil, 0, 1` (`0x4d9487`-`0x4d94ca` → `0x4d95bc`).
    let skill_req = (wire.req_skill_value != 0 && books.skills.is_some())
        .then(|| skill_lines?.line(wire.req_skill))
        .flatten()
        .map(|l| TrainerSkillReq {
            name: l.name.clone(),
            rank: wire.req_skill_value,
            met: skill_met,
        });
    let (is_trade_skill, learn_spell) = service_kind(wire.spell, spells);
    // The wrapper is never in `SkillLineAbility`, so the skill-line arm keys on the taught spell;
    // a service it cannot place drops, as in the client's builder, and is logged.
    let (group_key, group_name) = service_group(
        wire.spell,
        taught,
        trainer_type,
        cat,
        spells,
        skill_lines.map(|c| (c, books.race_class)),
        get,
    );
    if group_key == 0 && skill_lines.is_some() {
        log::debug!(
            "ui_trainer: trainer spell {} (teaches {taught}) has no skill line — dropped from the tree",
            wire.spell
        );
    }
    let live = live_service(
        wire,
        trainer_type,
        spells,
        skill_lines,
        books,
        icons,
        items,
        ask,
        text,
    );
    TrainerService {
        spell_id: wire.spell,
        name: display.map(|d| d.name.clone()),
        // `0x4d8b50` answers the record's NameSubtext, "" for a rankless spell (`0x4d8b84`), and
        // NULL without a Spell record (`0x4d8b58`), which `0x6f3890` pushes as nil.
        subtext: display.map(|d| d.rank.clone().unwrap_or_default()),
        texture: live.texture,
        icon_wait: live.icon_wait,
        description: live.description.map(|t| t.text(strings)),
        description_wait: live.description_wait,
        cost: wire.cost,
        prof_first_rank: wire.is_primary_prof_first_rank,
        category: cat,
        level_req: u32::from(wire.req_level),
        skill_req,
        ability_reqs: live.ability_reqs,
        is_trade_skill,
        learn_spell,
        group_key,
        group_name,
        tooltip: service_tooltip(wire.spell, spells),
        skill_step: display.is_some_and(|d| d.effects.contains(&SPELL_EFFECT_SKILL_STEP)),
        step_increase: step_increase(wire.spell, spells, skill_lines, get),
        skill_line: skill_line_name(wire.spell, spells, skill_lines, books),
        line_name: skill_lines
            .and_then(|c| c.line(group_key))
            .map(|l| l.name.clone()),
    }
}

/// What the getters read of one service at their call ([`TrainerServiceLive`]): the icon and the
/// description, with the product lookups they miss, and each required ability against the books.
#[allow(clippy::too_many_arguments)] // the reads one service's getters make
pub(super) fn live_service(
    wire: &TrainerSpell,
    trainer_type: u32,
    spells: &SpellCatalog,
    skill_lines: Option<&SkillLineCatalog>,
    books: &ReqBooks,
    icons: Option<&ItemDisplayCatalog>,
    items: &CastingInventory,
    ask: Ask<'_>,
    text: &ServiceText,
) -> TrainerServiceLive {
    let display = spells.get(wire.spell);
    // `GetTrainerServiceAbilityReq`'s flag (`0x4d96e0`), apart from the category: it starts at 1
    // (`0x4d9761`) and clears only when the requirement's record and the service spell's resolve
    // (`0x4d97c8`, `0x4d9842`) and the book holds neither the ability (`0x60c740`) nor a later
    // rank of it (`0x60c8d0`). A pet-learn service asks the pet's book, and no pet keeps the 1.
    let book = match display {
        None => None,
        Some(d) if d.effects.contains(&SPELL_EFFECT_LEARN_PET_SPELL) => books.pet,
        Some(_) => Some(books.player),
    };
    // All three slots, in place: the getter reads slot `i - 1` (`0x4d97a5`).
    let ability_reqs = wire
        .req_spells
        .iter()
        .map(|&s| {
            let req = spells.get(s);
            let known = |book: &BTreeSet<u32>| {
                book.contains(&s) || skill_lines.is_some_and(|c| c.higher_rank_known(s, book))
            };
            TrainerAbilityReq {
                spell_id: s as i32,
                name: req.map(|d| d.ranked_name()),
                met: req.is_none() || book.is_none_or(known),
            }
        })
        .collect();
    let (mut icon_wait, mut description_wait) = (None, None);
    // Over the wire spell, like the name and subtext ([`service_icon`]).
    let texture = service_icon_waiting(
        wire.spell,
        trainer_type,
        spells,
        icons,
        items,
        ask,
        &mut icon_wait,
    );
    let description = service_description_waiting(
        wire,
        trainer_type,
        spells,
        items,
        ask,
        text,
        &mut description_wait,
    );
    TrainerServiceLive {
        texture,
        icon_wait,
        description,
        description_wait,
        ability_reqs,
        skill_met: skill_req_met(wire, skill_lines, books),
    }
}

/// `GetTrainerServiceStepIncrease`'s text (`0x4da030`) for a wire spell's first skill-step effect:
/// `INCREASE_POTENTIAL` over the effect's skill line name and five times its step (the previous
/// step, record `+0x20`, is always 0). Nothing when there is no such effect, the step is 0 or the
/// line has no row; the binding adds the used-row refusal.
fn step_increase(
    wire_spell: u32,
    spells: &SpellCatalog,
    skill_lines: Option<&SkillLineCatalog>,
    get: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let (skill, step) = spells
        .learn_effects(wire_spell)
        .iter()
        .find_map(|e| match *e {
            LearnEffect::SkillStep { skill, step } => Some((skill, step)),
            _ => None,
        })?;
    if step == 0 {
        return None;
    }
    let line = skill_lines?.line(skill)?;
    let template = get("INCREASE_POTENTIAL")?;
    Some(benilla_ui::strings::fill(
        &template,
        &[
            benilla_ui::strings::Arg::S(&line.name),
            benilla_ui::strings::Arg::D(5 * i64::from(step)),
        ],
    ))
}

/// Build the Lua snapshot from [`TrainerOpen`] and the spell and skill catalogs.
pub(super) fn snapshot(
    open: &TrainerOpen,
    spells: &SpellCatalog,
    skill_lines: Option<&SkillLineCatalog>,
    books: &ReqBooks,
    icons: Option<&ItemDisplayCatalog>,
    items: &CastingInventory,
    ask: Ask<'_>,
    text: &ServiceText,
    strings: benilla_ui::strings::Strings<'_>,
) -> Option<TrainerState> {
    let get = |key: &str| strings.global(key);
    let guid = open.listed?;
    Some(TrainerState {
        guid,
        list: open.list,
        greeting: open.greeting.clone(),
        trainer_type: open.trainer_type,
        services: open
            .services
            .iter()
            .zip(open.known_key.iter().chain(std::iter::repeat(&false)))
            .map(|(w, &known_key)| {
                let mut service = resolve_service(
                    w,
                    open.trainer_type,
                    spells,
                    skill_lines,
                    books,
                    icons,
                    items,
                    ask,
                    text,
                    strings,
                );
                // The record keeps the -1 a list or a pass wrote, whatever its state now.
                if known_key && service.group_key != TRAINER_GROUP_KNOWN {
                    service.group_key = TRAINER_GROUP_KNOWN;
                    service.group_name = get("KNOWN_TALENTS_HEADER").unwrap_or_default();
                    service.line_name = None;
                }
                service
            })
            .collect(),
        // The engine builds the tree in `set_trainer` from each service's group key.
        groups: Vec::new(),
    })
}
