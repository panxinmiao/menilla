//! Combat-log outcomes and execute records from Benilla 63167449 combat_log/chat.rs.
//! The item cache's callback writes each waiting line at the answer's position.
use super::{
    chat_event, combat, spell_report, Emission, NativeSession, PacketFacts, Report, UnitClass, Word,
};
use crate::client::{casting_inventory::InventoryWait, query_cache::Ask};
use benilla_protocol::messages::{
    DispelFailed, EnchantmentLog, ExecuteLog, ObjectType, SpellDispelLog, SpellOutcomeLog,
};
use benilla_ui::strings::Arg;

const AURA_BREAK: &str = "CHAT_MSG_SPELL_BREAK_AURA";
const ENCHANTMENTS: &str = "CHAT_MSG_SPELL_ITEM_ENCHANTMENTS";
const TRADESKILLS: &str = "CHAT_MSG_SPELL_TRADESKILLS";
const MISC: &str = "CHAT_MSG_COMBAT_MISC_INFO";

const INSTAKILL: u32 = 1;
const OPEN_LOCK: u32 = 33;
const LEARN_SPELL: u32 = 36;
const OPEN_LOCK_ITEM: u32 = 59;
const DISMISS_PET: u32 = 102;

#[derive(Clone, Copy)]
struct Subject {
    guid: u64,
    class: UnitClass,
}

impl Subject {
    fn is_self(self) -> bool {
        self.class == UnitClass::Me
    }

    fn suffix(self, own: &'static str, other: &'static str) -> &'static str {
        if self.is_self() {
            own
        } else {
            other
        }
    }

    fn name(self, ctx: &PacketFacts<'_>) -> Option<String> {
        (!self.is_self()).then(|| ctx.name(self.guid))
    }

    fn word(self, key: &'static str, data: impl ToString) -> Option<Word> {
        self.is_self().then(|| Word::with(key, data))
    }
}

#[derive(Clone, Copy)]
struct Pair {
    source: Subject,
    target: Subject,
}

impl Pair {
    fn event(self, report: Report) -> &'static str {
        chat_event(self.source.class, self.target.class, report)
    }

    fn key(self, stem: &str) -> String {
        format!(
            "{stem}{}{}",
            self.source.suffix("SELF", "OTHER"),
            self.target.suffix("SELF", "OTHER"),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ItemLog {
    Enchantment,
    TradeSkill,
    FeedPet,
    Durability,
}

enum Replay {
    Enchantment(EnchantmentLog),
    TradeSkill(Subject),
    FeedPet(Subject),
    Durability { pair: Pair, spell: String },
}

impl Replay {
    fn kind(&self) -> ItemLog {
        match self {
            Self::Enchantment(_) => ItemLog::Enchantment,
            Self::TradeSkill(_) => ItemLog::TradeSkill,
            Self::FeedPet(_) => ItemLog::FeedPet,
            Self::Durability { .. } => ItemLog::Durability,
        }
    }

    fn line(self, ctx: &PacketFacts<'_>, item: &str) -> Option<Emission> {
        match self {
            Self::Enchantment(enchant) => ctx.enchantment_line(enchant, item),
            Self::TradeSkill(caster) => ctx.craft_line(caster, "TRADESKILL_LOG", item),
            Self::FeedPet(caster) => ctx.craft_line(caster, "FEEDPET_LOG", item),
            Self::Durability { pair, spell } => {
                // Durability repeats its range gate when an item record answers. Its
                // already classified type and template variant retain the packet's values.
                ctx.record_pair(pair.source.guid, pair.target.guid)?;
                ctx.durability_line(pair, &spell, Some(item))
            }
        }
    }
}

/// Source wait slots (0x6293f0/0x6295b0): use the first vacant slot on registration,
/// then take the last match of that item and callback kind on each answer.
#[derive(Default)]
pub(in crate::client) struct Waits {
    slots: Vec<Option<(u32, Replay)>>,
}

impl Waits {
    fn push(&mut self, entry: u32, replay: Replay) {
        let entry = Some((entry, replay));
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.is_none()) {
            *slot = entry;
        } else {
            self.slots.push(entry);
        }
    }

    fn take(&mut self, entry: u32, kind: ItemLog) -> Option<Replay> {
        let index = self.slots.iter().rposition(|slot| {
            slot.as_ref()
                .is_some_and(|(item, replay)| *item == entry && replay.kind() == kind)
        })?;
        self.slots[index].take().map(|(_, replay)| replay)
    }

    pub(in crate::client) fn clear(&mut self) {
        self.slots.clear();
    }
}

impl PacketFacts<'_> {
    fn record_pair(&self, source: u64, target: u64) -> Option<Pair> {
        let (a, b) = self.pair(source, target)?;
        Some(Pair {
            source: Subject {
                guid: source,
                class: a,
            },
            target: Subject {
                guid: target,
                class: b,
            },
        })
    }

    fn record_line<'a>(
        &self,
        event: &'static str,
        key: &str,
        args: impl IntoIterator<Item = Option<Arg<'a>>>,
        word: Option<Word>,
    ) -> Option<Emission> {
        let args: Vec<_> = args.into_iter().flatten().collect();
        self.formatted(event, key, &args, word)
    }

    pub(super) fn record_outcome(&self, log: &SpellOutcomeLog, immune: bool) -> Option<Emission> {
        if immune && log.log_format != 0 && !combat::periodic_spells(&self.state.cvars) {
            return None;
        }
        let spell = self.spell(log.spell_id)?;
        let pair = self.record_pair(log.caster, log.target)?;
        let (family, word, report) = if immune {
            ("IMMUNESPELL", "SPELL_IMMUNE", Report::SpellDamage)
        } else {
            ("PROCRESIST", "PROC_RESISTED", spell_report(spell))
        };
        let a = pair.source.name(self);
        let b = pair.target.name(self);
        self.record_line(
            pair.event(report),
            &pair.key(family),
            [
                b.as_deref().map(Arg::S),
                a.as_deref().map(Arg::S),
                Some(Arg::S(&spell.name)),
            ],
            pair.target.word(word, &spell.name),
        )
    }

    pub(super) fn record_dispel(&self, log: &SpellDispelLog) -> Vec<Emission> {
        if !self.held_unit(log.victim) {
            return Vec::new();
        }
        let Some(pair) = self.record_pair(log.victim, log.victim) else {
            return Vec::new();
        };
        let bearer = pair.source;
        let name = bearer.name(self);
        let key = format!("AURADISPEL{}", bearer.suffix("SELF", "OTHER"));
        log.spell_ids
            .iter()
            .filter_map(|&id| {
                let spell = self.spell(id)?;
                self.record_line(
                    AURA_BREAK,
                    &key,
                    [name.as_deref().map(Arg::S), Some(Arg::S(&spell.name))],
                    bearer.word("SPELL_DISPELLED", &spell.name),
                )
            })
            .collect()
    }

    pub(super) fn record_dispel_failed(&self, log: &DispelFailed) -> Vec<Emission> {
        let Some(pair) = self.record_pair(log.caster, log.victim) else {
            return Vec::new();
        };
        log.spell_ids
            .iter()
            .filter_map(|&id| {
                let spell = self.spell(id)?;
                self.spell_on_target(
                    pair,
                    "DISPELFAILED",
                    spell_report(spell),
                    &spell.name,
                    "DISPEL_FAILED",
                )
            })
            .collect()
    }

    /// Convention C slots, used by failures and interrupts: caster, target, then the
    /// affected aura or the interrupted spell rather than the packet's own cast.
    fn spell_on_target(
        &self,
        pair: Pair,
        family: &str,
        report: Report,
        spell: &str,
        word: &'static str,
    ) -> Option<Emission> {
        let a = pair.source.name(self);
        let b = pair.target.name(self);
        self.record_line(
            pair.event(report),
            &pair.key(family),
            [
                a.as_deref().map(Arg::S),
                b.as_deref().map(Arg::S),
                Some(Arg::S(spell)),
            ],
            pair.target.word(word, spell),
        )
    }

    pub(super) fn record_enchantment(&self, enchant: EnchantmentLog) -> Option<Emission> {
        // The item lookup precedes the enchant-record and range tests (0x628f83).
        self.item_record(enchant.item_entry, Replay::Enchantment(enchant))
    }

    fn enchantment_line(&self, enchant: EnchantmentLog, item: &str) -> Option<Emission> {
        let name = self
            .catalogs
            .inventory
            .enchants
            .as_ref()?
            .logged_name(enchant.enchant_id)?;
        if enchant.caster == 0 {
            if !self.held_unit(enchant.owner) {
                return None;
            }
            let owner = self.record_pair(enchant.owner, enchant.owner)?.source;
            let actor = owner.name(self);
            return self.record_line(
                ENCHANTMENTS,
                &format!("ITEMENCHANTMENTREMOVE{}", owner.suffix("SELF", "OTHER")),
                [
                    Some(Arg::S(name)),
                    actor.as_deref().map(Arg::S),
                    Some(Arg::S(item)),
                ],
                owner.word("ENCHANTMENT_REMOVED", name),
            );
        }
        let pair = self.record_pair(enchant.caster, enchant.owner)?;
        let event = if enchant.show_affiliation {
            pair.event(Report::SpellBuff)
        } else {
            ENCHANTMENTS
        };
        let a = pair.source.name(self);
        let b = pair.target.name(self);
        self.record_line(
            event,
            &pair.key("ITEMENCHANTMENTADD"),
            [
                a.as_deref().map(Arg::S),
                Some(Arg::S(name)),
                b.as_deref().map(Arg::S),
                Some(Arg::S(item)),
            ],
            pair.target.word("ENCHANTMENT_ADDED", name),
        )
    }

    fn item_record(&self, entry: u32, replay: Replay) -> Option<Emission> {
        let items = &self.state.casting_items;
        if let Some(item) = items.template(entry, 0, Ask::Event(&self.state.commands)) {
            return replay.line(self, &item.name);
        }
        if items.is_pending(entry) {
            let kind = replay.kind();
            items
                .combat_log_waits
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(entry, replay);
            items.wait_for(entry, InventoryWait::CombatLog(kind));
        }
        None
    }

    pub(super) fn record_execute_row(
        &self,
        caster: u64,
        spell_id: u32,
        effect: u32,
        row: ExecuteLog,
    ) -> Option<Emission> {
        match row {
            ExecuteLog::PowerDrain { .. } => None,
            ExecuteLog::ExtraAttacks { target, count } => {
                self.extra_attacks(target, count, spell_id)
            }
            ExecuteLog::CreateItem { item_entry } | ExecuteLog::FeedPet { item_entry } => {
                if !self.held_unit(caster) {
                    return None;
                }
                let caster = self.record_pair(caster, caster)?.source;
                let replay = match row {
                    ExecuteLog::CreateItem { .. } => Replay::TradeSkill(caster),
                    _ => Replay::FeedPet(caster),
                };
                self.item_record(item_entry, replay)
            }
            ExecuteLog::InterruptCast { target, spell_id } => {
                let interrupted = &self.spell(spell_id)?.name;
                self.spell_on_target(
                    self.record_pair(caster, target)?,
                    "SPELLINTERRUPT",
                    Report::SpellDamage,
                    interrupted,
                    "INTERRUPT",
                )
            }
            ExecuteLog::DurabilityDamage {
                target,
                item_entry,
                slot,
            } => {
                let spell = &self.spell(spell_id)?.name;
                let pair = self.record_pair(caster, target)?;
                if item_entry < 0 && slot < 0 {
                    self.durability_line(pair, spell, None)
                } else {
                    self.item_record(
                        u32::try_from(item_entry).ok()?,
                        Replay::Durability {
                            pair,
                            spell: spell.clone(),
                        },
                    )
                }
            }
            ExecuteLog::Target { target } if effect == DISMISS_PET => {
                self.dismiss_pet(caster, target)
            }
            ExecuteLog::Target { target } if effect == INSTAKILL => (target != caster)
                .then(|| self.record_cast(caster, spell_id, Some(target)))
                .flatten(),
            ExecuteLog::Target { target }
                if matches!(
                    effect,
                    18 | 38 | 63 | 69 | 79 | 91 | 108 | 113 | 114 | 116 | 125 | 126
                ) =>
            {
                self.record_cast(caster, spell_id, Some(target))
            }
            ExecuteLog::Target { target } if matches!(effect, OPEN_LOCK | OPEN_LOCK_ITEM) => {
                self.open_lock_line(caster, spell_id, target)
            }
            ExecuteLog::Target { .. } | ExecuteLog::Heal { .. } | ExecuteLog::Energize { .. } => {
                self.record_cast(caster, spell_id, None)
            }
        }
    }

    fn extra_attacks(&self, target: u64, count: u32, spell_id: u32) -> Option<Emission> {
        if count == 0 || !self.held_unit(target) {
            return None;
        }
        let spell = self.spell(spell_id)?;
        let pair = self.record_pair(target, target)?;
        let unit = pair.source;
        let name = unit.name(self);
        let singular = if count == 1 { "_SINGULAR" } else { "" };
        self.record_line(
            pair.event(spell_report(spell)),
            &format!(
                "SPELLEXTRAATTACKS{}{singular}",
                unit.suffix("SELF", "OTHER")
            ),
            [
                name.as_deref().map(Arg::S),
                Some(Arg::D(i64::from(count))),
                Some(Arg::S(&spell.name)),
            ],
            unit.word("EXTRA_ATTACKS", count),
        )
    }

    fn craft_line(&self, caster: Subject, stem: &str, item: &str) -> Option<Emission> {
        let name = caster.name(self);
        self.record_line(
            TRADESKILLS,
            &format!("{stem}{}", caster.suffix("_FIRSTPERSON", "_THIRDPERSON")),
            [name.as_deref().map(Arg::S), Some(Arg::S(item))],
            None,
        )
    }

    fn durability_line(&self, pair: Pair, spell: &str, item: Option<&str>) -> Option<Emission> {
        let a = pair.source.name(self);
        let b = pair.target.name(self);
        let family = if item.is_some() {
            "SPELLDURABILITYDAMAGE"
        } else {
            "SPELLDURABILITYDAMAGEALL"
        };
        self.record_line(
            pair.event(Report::SpellDamage),
            &pair.key(family),
            [
                a.as_deref().map(Arg::S),
                Some(Arg::S(spell)),
                b.as_deref().map(Arg::S),
                item.map(Arg::S),
            ],
            None,
        )
    }

    fn dismiss_pet(&self, caster: u64, target: u64) -> Option<Emission> {
        let caster = self.record_pair(caster, target)?.source;
        let name = caster.name(self);
        let pet = self.name(target);
        self.record_line(
            MISC,
            &format!("SPELLDISMISSPET{}", caster.suffix("SELF", "OTHER")),
            [name.as_deref().map(Arg::S), Some(Arg::S(&pet))],
            None,
        )
    }

    fn open_lock_line(&self, caster: u64, spell_id: u32, target: u64) -> Option<Emission> {
        let spell = self.spell(spell_id)?;
        if !self.held_unit(caster) {
            return None;
        }
        let fields = &self.state.objects.object(target)?.fields;
        let opened = if fields.is_item() {
            let entry = fields.object_entry()?;
            self.state
                .casting_items
                .template(entry, 0, Ask::Read)?
                .name
                .as_str()
        } else if fields.object_type() == Some(ObjectType::GameObject) {
            self.state.gameobjects.of(fields)?.name.as_str()
        } else {
            return None;
        };
        let pair = self.record_pair(caster, caster)?;
        let actor = pair.source.name(self);
        self.record_line(
            pair.event(spell_report(spell)),
            &format!("OPEN_LOCK_{}", pair.source.suffix("SELF", "OTHER")),
            [
                actor.as_deref().map(Arg::S),
                Some(Arg::S(&spell.name)),
                Some(Arg::S(opened)),
            ],
            None,
        )
    }

    pub(super) fn record_cast(
        &self,
        caster: u64,
        spell_id: u32,
        target: Option<u64>,
    ) -> Option<Emission> {
        let spell = self.spell(spell_id)?;
        if spell.attributes_ex4 & 1 != 0
            || spell
                .effects
                .iter()
                .any(|&id| matches!(id, LEARN_SPELL | OPEN_LOCK | OPEN_LOCK_ITEM))
        {
            return None;
        }
        let ability = spell.attributes & 0x10 != 0;
        if let Some(target) = target.filter(|&target| target != 0) {
            let pair = self.record_pair(caster, target)?;
            let a = pair.source.name(self);
            let b = pair.target.name(self);
            return self.record_line(
                pair.event(spell_report(spell)),
                &pair.key(if ability {
                    "SIMPLEPERFORM"
                } else {
                    "SIMPLECAST"
                }),
                [
                    a.as_deref().map(Arg::S),
                    Some(Arg::S(&spell.name)),
                    b.as_deref().map(Arg::S),
                ],
                pair.target.word("SPELL_CAST", &spell.name),
            );
        }
        if !self.held_unit(caster) {
            return None;
        }
        let pair = self.record_pair(caster, caster)?;
        let a = pair.source.name(self);
        let family = if ability {
            "SPELLTERSEPERFORM"
        } else {
            "SPELLTERSE"
        };
        self.record_line(
            pair.event(spell_report(spell)),
            &format!("{family}{}", pair.source.suffix("_SELF", "_OTHER")),
            [a.as_deref().map(Arg::S), Some(Arg::S(&spell.name))],
            pair.source.word("SPELL_CAST", &spell.name),
        )
    }
}

impl NativeSession {
    pub(in crate::client) fn combat_log_item_answered(
        &mut self,
        entry: u32,
        kind: ItemLog,
        known: bool,
    ) {
        let replay = self
            .shared
            .borrow()
            .casting_items
            .combat_log_waits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take(entry, kind);
        if let Some(replay) = replay.filter(|_| known) {
            let emissions = self.capture_combat(|ctx| {
                ctx.state
                    .casting_items
                    .template(entry, 0, Ask::Read)
                    .and_then(|item| replay.line(&ctx, &item.name))
                    .into_iter()
                    .collect()
            });
            self.emit_combat(emissions);
        }
    }
}

#[cfg(test)]
mod tests;
