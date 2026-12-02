//! Source item-template and descriptor facts required by the cast ladder.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! This owns no inventory simulation or item-use UI: slots, stacks, durability
//! and ammo are always read from the canonical ObjectWorld at the rung.
use super::{
    chat::combat_events::records,
    query_cache::{Ask, QueryCache},
    wdb::SavedCache,
};
use benilla_formats::{ItemSubClassCatalog, SpellDisplay};
use benilla_protocol::{
    messages::{opcode, ItemInfo},
    ObjectFields, SessionEvent,
};
use crossbeam_channel::Sender;
use menilla_session::{
    world::{ObjectNotice, ObjectWorld},
    ClientCommand,
};
use std::sync::Mutex;
pub(crate) mod equipment;
mod refusal;
pub(crate) mod walk;
pub(crate) use walk::{action_count, count_of, stack_counts, InventoryScope};

#[derive(Default)]
pub(crate) struct CastingInventory {
    templates: QueryCache<u32, ItemInfo>,
    callbacks: Mutex<Vec<(u32, InventoryWait)>>,
    pub(super) combat_log_waits: Mutex<records::Waits>,
    refusal: Mutex<Option<refusal::RefusalWalk>>,
    landed: Vec<InventoryLanded>,
}

impl SavedCache for CastingInventory {
    const FILE: &'static str = "itemcache.bin";
    const TAG: u32 = 0x5749_4442;
    const ANSWER: u16 = opcode::SMSG_ITEM_QUERY_SINGLE_RESPONSE;
    type Record = ItemInfo;

    fn store(&self) -> &QueryCache<u32, ItemInfo> {
        &self.templates
    }

    fn store_mut(&mut self) -> &mut QueryCache<u32, ItemInfo> {
        &mut self.templates
    }

    fn install(&mut self, answer: SessionEvent) {
        if let SessionEvent::ItemTemplate {
            entry,
            info: Some(info),
        } = answer
        {
            self.templates.insert(entry, *info);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InventoryWait {
    CastFailure { spell: u32, reason: u8 },
    CombatLog(records::ItemLog),
    ActionSlots,
    SetUp(u64),
    Entry(u64),
    Swap,
    AutoEquip,
    Ammo,
    Tooltip,
    LockKey,
    TryOn,
    Trainer,
    TradeSkill,
    TradeSkillBuild,
    Craft,
    LootRow,
    LootRoll(u32),
    Push,
    ItemCooldown,
    CooldownQuery,
    Merchant,
    Stationery,
    SendMail,
    Trade,
    AuctionPage(usize),
    AuctionMessage,
    AuctionSell,
    Buyback,
    QuestLog,
    Quest,
    QuestReward,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InventoryLanded {
    pub(crate) entry: u32,
    pub(crate) callback: InventoryWait,
    pub(crate) known: bool,
}
impl CastingInventory {
    pub(crate) fn cached_template_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.templates.iter().map(|(&id, _)| id)
    }
    pub(crate) fn held(&self, entry: u32) -> Option<&ItemInfo> {
        self.templates.get(entry)
    }
    pub(super) fn template_known(&self, entry: u32) -> bool {
        self.templates.knows(entry)
    }
    pub(crate) fn is_pending(&self, entry: u32) -> bool {
        self.templates.knows(entry) && !self.templates.answered(entry)
    }
    pub(crate) fn template_answered_unknown(&self, entry: u32) -> bool {
        self.templates.answered_unknown(entry)
    }
    pub(crate) fn cancel_waits(&self, kind: InventoryWait) {
        self.callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(_, callback)| *callback != kind);
    }
    pub(crate) fn cancel_wait(&self, entry: u32, kind: InventoryWait) {
        self.callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|&waiting| waiting != (entry, kind));
    }
    /// Lookup callbacks remain registration ordered. Failure callbacks have
    /// dedupe flag zero; bar record callbacks explicitly use wait_once.
    pub(crate) fn wait_for(&self, entry: u32, callback: InventoryWait) {
        if entry != 0 && !self.walk_takes(entry, callback, false) {
            self.callbacks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((entry, callback));
        }
    }
    pub(crate) fn wait_once(&self, entry: u32, callback: InventoryWait) {
        if entry == 0 || self.walk_takes(entry, callback, true) {
            return;
        }
        let mut callbacks = self.callbacks.lock().unwrap_or_else(|e| e.into_inner());
        if !callbacks.contains(&(entry, callback)) {
            callbacks.push((entry, callback));
        }
    }
    pub(crate) fn take_landed(&mut self) -> Vec<InventoryLanded> {
        std::mem::take(&mut self.landed)
    }
    pub(crate) fn free_store_callbacks(&mut self) {
        self.callbacks
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(_, cb)| {
                matches!(
                    cb,
                    InventoryWait::SetUp(_)
                        | InventoryWait::ItemCooldown
                        | InventoryWait::Swap
                        | InventoryWait::AutoEquip
                )
            });
        self.landed.clear();
        self.combat_log_waits
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
    /// Source `Items::clear_session`: a dead socket drops even engine callbacks. This is
    /// distinct from interface callback teardown; actual valid templates remain cached.
    pub(crate) fn clear_session(&mut self) {
        self.templates.clear_pending();
        self.callbacks
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.landed.clear();
        self.combat_log_waits
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.refusal
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
    pub(crate) fn template(&self, entry: u32, guid: u64, ask: Ask<'_>) -> Option<&ItemInfo> {
        if self.in_refusal_walk(entry) {
            return self.templates.get(entry);
        }
        self.templates.read(entry, ask, |commands| {
            let _ = commands.send(ClientCommand::ItemQuery { entry, guid });
        })
    }
    /// Actual authoritative query answer or refusal. A refusal does not create
    /// a zero-filled template and is asked again only at a source asking read.
    pub(crate) fn event(&mut self, event: &SessionEvent) -> bool {
        match event {
            SessionEvent::ItemTemplate { entry, info } => {
                let run = match info {
                    Some(info) => {
                        self.templates.insert(*entry, (**info).clone());
                        true
                    }
                    None => self.templates.refuse(*entry) != super::query_cache::Refused::Nothing,
                };
                if run {
                    let callbacks = self.callbacks.get_mut().unwrap_or_else(|e| e.into_inner());
                    let mut index = 0;
                    while index < callbacks.len() {
                        if callbacks[index].0 == *entry {
                            let (_, callback) = callbacks.remove(index);
                            self.landed.push(InventoryLanded {
                                entry: *entry,
                                callback,
                                known: info.is_some(),
                            });
                        } else {
                            index += 1;
                        }
                    }
                }
                true
            }
            SessionEvent::Connected { .. } => {
                self.templates.clear_pending();
                false
            }
            SessionEvent::Disconnected { .. } => {
                self.clear_session();
                false
            }
            _ => false,
        }
    }
    /// Source item creation asks its template. Cast requirement rungs themselves
    /// only read those records, as 0x6e428f does.
    pub(crate) fn notice(
        &self,
        notice: &ObjectNotice,
        objects: &ObjectWorld,
        commands: &Sender<ClientCommand>,
    ) {
        let ObjectNotice::CreateHook(guid) = notice else {
            return;
        };
        let Some(object) = objects.object(*guid).filter(|o| o.fields.is_item()) else {
            return;
        };
        if let Some(entry) = object.fields.object_entry() {
            self.template(entry, *guid, Ask::Event(commands));
        }
    }
    pub(crate) fn reagent_totem_refusal(
        &self,
        d: &SpellDisplay,
        player: Option<&ObjectFields>,
        objects: &ObjectWorld,
    ) -> Option<(u8, u32)> {
        let player = player?;
        for entry in d.totems.iter().copied().filter(|&entry| entry != 0) {
            if count_of(player, objects, entry, InventoryScope::DEFAULT) == 0 {
                return Some((0x78, entry));
            }
        }
        for (entry, needed) in d.reagents.iter().copied().filter(|&(entry, _)| entry != 0) {
            if count_of(player, objects, entry, InventoryScope::DEFAULT) < needed {
                return Some((0x5c, entry));
            }
        }
        None
    }
    /// 0x6e40e0: equipment refusal precedes ammo refusal. Missing templates keep
    /// the source's benefit-of-the-doubt equipment match and skip ammo's type.
    pub(crate) fn equipped_failure(
        &self,
        d: &SpellDisplay,
        player: Option<&ObjectFields>,
        objects: &ObjectWorld,
        subclasses: Option<&ItemSubClassCatalog>,
    ) -> Option<(u8, Option<u32>)> {
        let player = player?;
        if !equipment::equipped_item_fits(d, player, objects, self) {
            return Some((equipment::equipped_item_reason(d), None));
        }
        equipment::ammo_refusal(
            d,
            player,
            objects,
            self,
            &|class, subclass| subclasses.map_or(0, |catalog| catalog.flags(class, subclass)),
            &|entry| count_of(player, objects, entry, InventoryScope::DEFAULT),
        )
        .map(|kind| (0x2f, Some(kind)))
    }
}

/// The main hand is hidden first if it is a weapon, else the off hand. Ranged
/// weapons are never hidden, and an uncached template is not guessed a weapon.
pub(crate) fn disarmed_equipment_slot(
    player: &ObjectFields,
    objects: &ObjectWorld,
    items: &CastingInventory,
) -> Option<u8> {
    if player.unit_flags() & 0x0020_0000 == 0 {
        return None;
    }
    let class = |slot: u8| {
        let guid = player.player_inv_slot(slot).filter(|&g| g != 0)?;
        let entry = objects.object(guid)?.fields.object_entry()?;
        Some(items.template(entry, 0, Ask::Read)?.class as u8)
    };
    if class(15) == Some(2) {
        Some(15)
    } else if class(16) == Some(2) {
        Some(16)
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
