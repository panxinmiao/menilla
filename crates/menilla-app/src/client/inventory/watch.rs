//! Pinned631 complete item watcher kernel with native notify placement.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{casting_inventory::CastingInventory, query_cache::Ask};
use benilla_protocol::{
    field::{
        FIELD_CONTAINER_SLOT_1, FIELD_ITEM_ENCHANTMENT, FIELD_ITEM_SPELL_CHARGES,
        FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY, FIELD_PLAYER_INV_SLOT_HEAD,
        FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR,
    },
    messages::{ObjectType, ITEM_FLAG_CHARTER},
    ObjectFields,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum List {
    Type,
    Object,
}
pub(crate) type Place = (u16, u16, List);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldNotice {
    Player { id: u16 },
    Signal { guid: u64, id: u16 },
}
mod id {
    pub(crate) const UNIT_INVENTORY_CHANGED: u16 = 186;
    pub(crate) const PLAYERBANKSLOTS_CHANGED: u16 = 347;
}
pub(crate) struct Notified<'a> {
    pub(crate) first: &'a dyn Fn(std::ops::Range<u16>) -> Option<u16>,
    pub(crate) edge: &'a dyn Fn(u16) -> Option<(u32, u32)>,
    pub(crate) visit: u16,
}
impl Notified<'_> {
    fn is_quiet(&self) -> bool {
        (self.first)(0..u16::MAX).is_none()
    }
    fn edge(&self, index: u16) -> Option<(u32, u32)> {
        (self.edge)(index)
    }
    fn place(&self, range: std::ops::Range<u16>, list: List) -> Option<Place> {
        let start = range.start;
        let first = (self.first)(range)?;
        (first == self.visit).then_some((first, start, list))
    }
}
/// One run of a reference handler on the active player's items, in the order the packets ran
/// them. Entries are `OBJECT_FIELD_ENTRY` values; an item the handler could not find has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ItemNotice {
    /// `CGItem_C::Deactivate` (`0x5d8660`) on our item, from a destroy or the out-of-range list
    /// (`0x464920` runs it for both): the interface refreshes from `0x5d8786` on.
    Destroyed { guid: u64, entry: u32 },
    /// The record set up (`0x5d8440`) on our item while in the world (`[0xb4b424]`, `0x5d84ff`):
    /// at its create when the record is cached (`0x5d8300`), else when the answer lands
    /// (`0x5d8390`).
    Record { guid: u64, entry: u32 },
    /// The answer to an [`Self::Entry`] miss, its callback `0x5d96b0`: the new entry's slots
    /// refresh (`0x5d96bd`), then `0x4f9480` and `0x4c7180` with the guid. It has no world latch
    /// and finds no item: it runs for the request, whatever the item has become since.
    EntryRecord { guid: u64, entry: u32 },
    /// `ITEM_FIELD_STACK_COUNT`'s watcher `0x5d9400`.
    StackCount { guid: u64, entry: u32 },
    /// `ITEM_FIELD_SPELL_CHARGES`'s watcher `0x5d9540`.
    SpellCharges { guid: u64, entry: u32 },
    /// `OBJECT_FIELD_ENTRY`'s watcher `0x5d95e0`: the old entry's slots refresh at once
    /// (`0x5d963e`), the new one's when its record is cached (`0x5d9676`); a miss asks with the
    /// callback `0x5d96b0` and waits for the answer, an [`Self::EntryRecord`].
    Entry {
        guid: u64,
        old: u32,
        new: u32,
        new_cached: bool,
    },
    /// `ITEM_FIELD_ENCHANTMENT`'s watcher `0x5d95a0` into `0x5d9a90`, which passes over a charter
    /// (record flags `0x2000`, `0x5d9aa8`) and acts for the active player's item only.
    Enchantment { guid: u64, entry: u32 },
    /// A seat of the backpack or keyring (`0x4f8db0`) or of an equipped or bank bag (`0x4f90d0`)
    /// took another guid: the items that left and arrived, each when it is still an object.
    Seat { old: Option<u32>, new: Option<u32> },
    /// A bag seat, 19-22 or 63-68, took another guid (`0x4f8ec0`): the entries of the new bag's
    /// items, in slot order (`0x4f8f48`).
    Bag { entries: Vec<u32> },
    /// One of our visible items changed (`0x5dee30`, for the active player): the old and new
    /// `PLAYER_VISIBLE_ITEM_<n>_0`.
    Visible { old: u32, new: u32 },
    /// Another player's visible item changed (`0x5dee30` ahead of its test for the active player,
    /// `0x5dee82`): the profession and craft lists' rebuilds (`0x5dee70`, `0x5dee75`) and the
    /// alert recompute (`0x5dee7a`) alone, with no recount.
    ForeignVisible,
    /// The record a trade getter asked for landed: its callback `0x4c0340` signals `TRADE_UPDATE`
    /// (`0x4c034f`), for a ready record only. Each getter call that missed registered one callback
    /// with no dedupe (`0x4c017f`, `0x4c0582`), so an answer writes one notice per call, after the
    /// notices of the handlers that registered earlier. It concerns no item of ours.
    TradeRecord { entry: u32 },
    /// A record landed that tooltips wait on: the item tooltips' callback `0x52e530` rebuilds
    /// each from what it keeps, and the spell tooltips' `0x52f820` counts its answers down
    /// ([`crate::ui_items::feed::tooltips_answered`]), for a found record only
    /// (`0x52e551`, `0x52f826`). It concerns no item of ours.
    TooltipRecord { entry: u32 },
    /// A record landed that an action slot's lookup asked for: the bar's callback `0x4e5b80`
    /// recounts the entry (`0x4e5b8a` → `0x4e5c70`), for a found record only (`0x4e5b86`). It
    /// concerns no item of ours.
    ActionRecord { entry: u32 },
    /// The key record a game object plate's lock line waited on landed: its callback `0x52ad10`
    /// builds `GameTooltip`'s game object plate again while it keeps one (`0x52ad34`-`0x52ad52`),
    /// for a found record only (`0x52ad2f`). It concerns no item of ours.
    LockKeyRecord,
}

/// What a notice asks of the trade's own column (`0x4bfb10`, `0x4bfb60`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TradeTouch {
    /// The item is gone: its slot clears (`0x5d87a7`).
    Gone(u64),
    /// The item restacked or took an enchantment: its slot is placed again (`0x5d94f0`,
    /// `0x5d9b0c`).
    Changed(u64),
}

/// An unlock a run opens with, ahead of its recount.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Unlock {
    /// `UnlockItem` (`0x495420`) on one nonzero guid: its `ITEM_LOCK_CHANGED` fires whether or
    /// not the guid names an item we hold (`0x495450`).
    Item(u64),
    /// A stackable item's arrival or stack-count change (`0x5d8590`, `0x5d94af` into `0x6221e0`):
    /// every item of ours with its entry the walk reaches ([`kin`]), bar the trade, mail and
    /// auction attachments, unlocks, then one `ITEM_LOCK_CHANGED` (`0x5d859a`, `0x5d94b9`).
    Entry(Vec<u64>),
}

/// The item objects a run frees, whose locks go with them silently, at its packet's place. The
/// lock is the object's bit (`item+0x314` bit 0), which the constructor alone zeroes (`0x5d823e`)
/// and a release leaves set, as the object lives on in the released table (`0x464920`) and a block
/// that brings it back reuses it (`0x464530`): only a free takes it, and the next object under the
/// guid starts unlocked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Freed {
    #[default]
    Nothing,
    /// The destroy's free of a live or released item (`0x467521`), or a new object's free of the
    /// oldest released one of its type (`0x466e55`).
    Items(Vec<u64>),
    /// Every object, as the world's load and the session's end free them (`0x467700` →
    /// `0x467800`).
    All,
}

/// A bag event a run signals after its recount, at its handler's place in the run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BagEvent {
    /// `RaiseBagUpdate` (`0x4f9370`): the action bar's usable refresh `0x4e5c00` (`0x4f9374`), then
    /// `BAG_UPDATE` with the container's number when it is the player (0) or a cached bag
    /// ([`BagCache::number`]), else nothing more (`0x4f93ae`).
    Raise(Option<i64>),
    /// `BAG_UPDATE` signalled directly: the keyring's -2 (`0x4f8e8a`) and the rescan's (`0x4f9343`).
    Update(i64),
    /// `BAG_CLOSED` (`0x4f92b5`), the rescan's alone.
    Closed(i64),
    /// `PLAYERBANKSLOTS_CHANGED` with no argument, the inventory watcher's (`0x5ddd69`).
    BankSlots,
    /// `BAG_OPEN` (`0x4f9434`, `0x4f9469`), `SMSG_OPEN_CONTAINER`'s ([`BagCache::opens`]).
    Open(i64),
}

/// One run of an item watcher's callback, readied at its packet: the notice our item's readers act
/// on, when the item is ours, the unlocks it opens with, the bag events it signals and the unit
/// signals it ends in, each in its order. A record set-up on another's item runs the owner's
/// signal alone (`0x5d8521` → `0x5d85ed`); the inventory watcher `0x5ddcf0` runs an unlock and the
/// bank's event with no notice, and `SMSG_OPEN_CONTAINER` its `BAG_OPEN`s.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) notice: Option<ItemNotice>,
    pub(crate) signals: Vec<FieldNotice>,
    pub(crate) unlocks: Vec<Unlock>,
    pub(crate) bags: Vec<BagEvent>,
    /// The handler runs the alert recompute `0x4c7ee0`, which signals `UPDATE_INVENTORY_ALERTS`
    /// (`0x4c8085`): the ammunition's stack count (`0x5d952a`), the enchantment (`0x5d9b2f`) and a
    /// visible item (`0x5dee7a`) among their steps, and alone the flags' force-red bit
    /// (`0x5d97aa`) and the durability (`0x5d9920`).
    pub(crate) alerts: bool,
    /// The item objects freed at the run's place, after everything else it does.
    pub(crate) freed: Freed,
    /// The item whose deactivate lets the cursor go when it holds it, before everything else the
    /// run does ([`Self::clearing_cursor`]).
    pub(crate) cursor: Option<u64>,
}

impl Run {
    /// Whether the run does nothing.
    pub(crate) fn is_empty(&self) -> bool {
        self.notice.is_none()
            && self.signals.is_empty()
            && self.unlocks.is_empty()
            && self.bags.is_empty()
            && !self.alerts
            && self.freed == Freed::Nothing
            && self.cursor.is_none()
    }

    /// A run that frees `freed` and does nothing else.
    pub(crate) fn freeing(freed: Freed) -> Self {
        Self {
            freed,
            ..Self::default()
        }
    }

    /// `CGItem_C::Deactivate`'s cursor leg on `item` (`0x5d86c9`-`0x5d86e9`): an item the cursor
    /// holds (`GetCursorItemGuid 0x494c60`) is let go as `ClearCursor(1, 1)` (`0x495190`), which
    /// unlocks it (`0x4951d9`) and signals as it runs. The cursor is the interface's, so the run
    /// compares it where it fires, at the deactivate's place.
    pub(crate) fn clearing_cursor(item: u64) -> Self {
        Self {
            cursor: Some(item),
            ..Self::default()
        }
    }

    /// A handler's run that does nothing but the alert recompute.
    fn alerts() -> Self {
        Self {
            alerts: true,
            ..Self::default()
        }
    }
}

/// The bag cache `0xbdd060`: the guids of bags 1 to 10 (the four equipped, then the six bank bags)
/// as the rescan `0x4f91a0` last stored them. The world-enter cascade's watcher set-up zeroes and
/// rescans it (`0x4f8cc0`, `0x4f8da6`); a bag seat's watcher rescans it (`0x4f8f66`). A bag in it
/// has its slots watched (`0x4f932a`, removed at `0x4f9299`) and a number its events carry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BagCache(
    pub(crate) [u64; 10],
    /// Each bag's watched slots: its slot count when the rescan stored it, read off the bag
    /// object (`0x4f92e3`, `0x4f92fd`), and none for a bag the rescan did not find (`0x4f92ec`).
    pub(crate) [u8; 10],
);

impl BagCache {
    /// The guid in the seat of bag `n`, 1 to 10: seat `n + 18` for 1-4, `n + 58` for 5-10
    /// (`0x4f91f8`, `0x4f9204`).
    fn seat_of(player: &ObjectFields, n: u8) -> u64 {
        seat_guid(player, if n <= 4 { n + 18 } else { n + 58 })
    }

    /// `RaiseBagUpdate`'s number for `container` (`0x4f9370`): 0 for the active player
    /// (`0x4f938c`), the cache index plus 1 for a cached bag (`0x4f93b3`), else none.
    pub(crate) fn number(&self, me: Option<u64>, container: u64) -> Option<i64> {
        if me == Some(container) {
            return Some(0);
        }
        self.0
            .iter()
            .position(|&g| g == container)
            .map(|i| i as i64 + 1)
    }

    /// `0x4f9410`'s `BAG_OPEN` numbers for `container`: 0 for the active player alone
    /// (`0x4f9428`), else every cache index it matches, plus 1, the scan going on past a match
    /// (`0x4f9445`-`0x4f9475`).
    pub(crate) fn opens(&self, me: Option<u64>, container: u64) -> Vec<i64> {
        if me == Some(container) {
            return vec![0];
        }
        (1..=10)
            .zip(self.0)
            .filter(|&(_, g)| g == container)
            .map(|(n, _)| n)
            .collect()
    }

    /// How many of `bag`'s slots are watched: its count when the cache stored it.
    fn watched(&self, bag: u64) -> u8 {
        self.0
            .iter()
            .zip(self.1)
            .filter(|&(&g, _)| g == bag)
            .map(|(_, n)| n)
            .max()
            .unwrap_or(0)
    }

    /// The rescan `0x4f91a0` over the active player's bag seats: a bag whose guid differs from the
    /// cache fires `BAG_CLOSED` when the old one was not zero (`0x4f9245`, `0x4f92b5`), is stored
    /// (`0x4f92c7`) with its slots watched over the count `lookup` finds (`0x4f92fd`), and fires
    /// `BAG_UPDATE` when the new one is not zero (`0x4f92cc`, `0x4f9343`), bag by bag.
    fn rescan<'a>(
        &mut self,
        player: &ObjectFields,
        lookup: &dyn Fn(u64) -> Option<&'a ObjectFields>,
    ) -> Vec<BagEvent> {
        let mut out = Vec::new();
        for n in 1..=10u8 {
            let i = usize::from(n - 1);
            let now = Self::seat_of(player, n);
            if now == self.0[i] {
                continue;
            }
            if self.0[i] != 0 {
                out.push(BagEvent::Closed(i64::from(n)));
            }
            self.0[i] = now;
            self.1[i] = slot_count(now, lookup);
            if now != 0 {
                out.push(BagEvent::Update(i64::from(n)));
            }
        }
        out
    }

    /// The world-enter cascade's set-up of the cache (`0x4f8cc0`: zeroed, then rescanned at
    /// `0x4f8da6`), which leaves it holding the player's bags, each watched over its count; its
    /// `BAG_UPDATE`s fire with the interface's world-enter events.
    pub(crate) fn seat<'a>(
        &mut self,
        player: &ObjectFields,
        lookup: &dyn Fn(u64) -> Option<&'a ObjectFields>,
    ) {
        self.0 = std::array::from_fn(|i| Self::seat_of(player, i as u8 + 1));
        self.1 = self.0.map(|g| slot_count(g, lookup));
    }
}

/// The slot count the rescan registers a bag's watchers over: the container's first field, read
/// off the object `0x468460(guid, TYPEMASK_CONTAINER)` finds (`0x4f92d9`-`0x4f9300`), none when
/// it finds none or the count is not positive (`0x4f9304`).
fn slot_count<'a>(bag: u64, lookup: &dyn Fn(u64) -> Option<&'a ObjectFields>) -> u8 {
    if bag == 0 {
        return 0;
    }
    lookup(bag)
        .filter(|f| f.is_container())
        .and_then(|f| f.container_num_slots())
        .map_or(0, |n| n.min(36) as u8)
}

/// The scopes of the inventory walk `0x622420` the entry unlocks take (`0x6221e0`): the arrival's
/// flags 0, which the walk widens to equipment, bags, backpack and keyring (`0x622439`), and the
/// stack-count write's 8, which adds the bank and its bags. Neither reaches buyback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Walk {
    Arrival,
    Stack,
}

/// The items of `entry` the walk reaches from the player `store`, sorted. A bag reached is walked
/// inside (`0x62256d`). A broken item, durability 0 of a nonzero maximum on an unwrapped item, and
/// one flagged `0x10` are passed over (`0x6224f7`-`0x622513`).
pub(crate) fn kin<'a>(
    store: &ObjectFields,
    lookup: &dyn Fn(u64) -> Option<&'a ObjectFields>,
    walk: Walk,
    entry: u32,
) -> Vec<u64> {
    let in_scope = |i: u8| match i {
        0..=38 | 81..=112 => true,
        39..=68 => walk == Walk::Stack,
        _ => false,
    };
    let passed_over = |f: &ObjectFields| {
        let flags = f.item_flags().unwrap_or(0);
        let broken = flags & 0x8 == 0
            && f.item_max_durability().unwrap_or(0) > 0
            && f.item_durability().unwrap_or(0) == 0;
        broken || flags & 0x10 != 0
    };
    fn walk_item<'a>(
        guid: u64,
        lookup: &dyn Fn(u64) -> Option<&'a ObjectFields>,
        entry: u32,
        passed_over: &dyn Fn(&ObjectFields) -> bool,
        out: &mut Vec<u64>,
    ) {
        let Some(f) = lookup(guid).filter(|f| !passed_over(f)) else {
            return;
        };
        if f.object_entry() == Some(entry) {
            out.push(guid);
        }
        let n = f.container_num_slots().unwrap_or(0).min(36) as u8;
        for j in 0..n {
            if let Some(inner) = f.container_slot(j).filter(|&g| g != 0) {
                walk_item(inner, lookup, entry, passed_over, out);
            }
        }
    }
    let mut out = Vec::new();
    for seat in (0..113u8).filter(|&i| in_scope(i)) {
        let guid = seat_guid(store, seat);
        if guid != 0 {
            walk_item(guid, lookup, entry, &passed_over, &mut out);
        }
    }
    out.sort_unstable();
    out
}

impl ItemNotice {
    /// The entries the handler passes to the action bar's `0x4e5c70`, in call order.
    pub(crate) fn recounts(&self) -> Vec<u32> {
        match self {
            Self::Destroyed { entry, .. }
            | Self::Record { entry, .. }
            | Self::EntryRecord { entry, .. }
            | Self::StackCount { entry, .. }
            | Self::SpellCharges { entry, .. }
            | Self::Enchantment { entry, .. }
            | Self::ActionRecord { entry } => vec![*entry],
            Self::Entry {
                old,
                new,
                new_cached,
                ..
            } => {
                let mut out = vec![*old];
                if *new_cached {
                    out.push(*new);
                }
                out
            }
            Self::Seat { old, new } => old.iter().chain(new.iter()).copied().collect(),
            Self::Bag { entries } => entries.clone(),
            Self::Visible { old, new } => vec![*old, *new],
            Self::TradeRecord { .. }
            | Self::TooltipRecord { .. }
            | Self::LockKeyRecord
            | Self::ForeignVisible => Vec::new(),
        }
    }

    /// The trade's part, after the action bar's: each handler calls `0x4e5c70` before the trade
    /// scan (`0x5d8798` then `0x5d87a7`, `0x5d94e1` then `0x5d94f0`, `0x5d9afd` then
    /// `0x5d9b0c`).
    pub(crate) fn trade(&self) -> Option<TradeTouch> {
        match *self {
            Self::Destroyed { guid, .. } => Some(TradeTouch::Gone(guid)),
            Self::StackCount { guid, .. } | Self::Enchantment { guid, .. } => {
                Some(TradeTouch::Changed(guid))
            }
            _ => None,
        }
    }
}

/// The watched part of the player's array, in the reference's flat numbering (`(n - 0x4a8) / 8`):
/// the bag seats under `0x4f8ec0` and the backpack and keyring under `0x4f8db0`, as `0x4f8cc0`
/// registers them. Equipment (0-18), the bank (39-62) and buyback (69-80) have no watcher here.
fn seat_watcher(seat: u8) -> Option<SeatWatcher> {
    match seat {
        19..=22 | 63..=68 => Some(SeatWatcher::Bag),
        23..=38 | 81..=112 => Some(SeatWatcher::Item),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SeatWatcher {
    Bag,
    Item,
}

/// The seats the inventory watcher `0x5ddcf0` watches, as `0x5dd8a0` registers it: equipment and
/// bags (`0x4a8`-`0x558`), the bank and its bags (`0x5e0`-`0x6c8`) and the keyring
/// (`0x730`-`0x828`); not the backpack or buyback.
fn inventory_watched(seat: u8) -> bool {
    matches!(seat, 0..=22 | 39..=68 | 81..=112)
}

/// `ITEM_FIELD_FLAGS` and `ITEM_FIELD_DURABILITY`, the watches `0x5d9360` registers at item
/// offsets `0x3c` and `0xa0` (`0x5d93d0`, `0x5d93ea`).
const FIELD_ITEM_FLAGS: u16 = 21;
const FIELD_ITEM_DURABILITY: u16 = 46;

/// `INVTYPE_AMMO` (vmangos `ItemPrototype.h`), the stack-count watcher's recompute gate
/// (`0x5d9525`).
const INVTYPE_AMMO: u32 = 0x18;

/// The equipment slots with a visible-item watcher: mask `0x7c3fd` of `0x5e2510`, slots 0 and 2-9
/// and 14-18; the neck, rings and trinkets have none.
const VISIBLE_WATCHED: u32 = 0x7c3fd;

/// What the watchers read besides the block: our guid, the world latch, the object lookup and the
/// record cache.
pub(crate) struct Watch<'a, F>
where
    F: Fn(u64) -> Option<&'a ObjectFields>,
{
    /// The active player's guid (`0x468550`), known from the login on.
    pub(crate) me: Option<u64>,
    /// `0x468460(guid, TYPEMASK_ITEM)` and kin: a live object's fields.
    pub(crate) lookup: F,
    pub(crate) items: &'a CastingInventory,
}

impl<'a, F> Watch<'a, F>
where
    F: Fn(u64) -> Option<&'a ObjectFields>,
{
    /// The world latch `[0xb4b424]`, set when our own player arrives (`0x4908ce`): our player is
    /// a live object.
    fn in_world(&self) -> bool {
        self.me.is_some_and(|me| (self.lookup)(me).is_some())
    }

    /// The item behind a guid and its entry, as `0x468460(guid, 2)` finds it.
    fn entry_of(&self, guid: u64) -> Option<u32> {
        if guid == 0 {
            return None;
        }
        (self.lookup)(guid)
            .filter(|f| f.is_item())
            .and_then(ObjectFields::object_entry)
    }

    /// Whether `fields` is an item the active player owns (`ITEM_FIELD_OWNER`, `[item+0x114]`).
    fn ours(&self, fields: &ObjectFields) -> bool {
        fields.is_item() && self.me.is_some() && fields.item_owner() == self.me
    }

    /// The notices of one block's notify on `guid` ([`Notified`]): `fields`
    /// is the store now.
    #[cfg(test)]
    pub(crate) fn values(
        &self,
        guid: u64,
        kind: ObjectType,
        fields: &ObjectFields,
        block: &Notified,
        bags: &mut impl std::ops::DerefMut<Target = BagCache>,
    ) -> Vec<ItemNotice> {
        self.placed_values(guid, kind, fields, block, bags)
            .into_iter()
            .filter_map(|(_, r)| r.notice)
            .collect()
    }

    /// The runs of one block's notify on `guid` ([`Notified`]), `fields` the
    /// store now, each with its watch's place in the notify pass
    /// ([`crate::field_watch::in_watch_order`]): the item type watchers `0x5d9360` registers
    /// (`0x468070`) and the visible-item ones of `0x5e2510`, on the type list; the inventory
    /// watcher `0x5dd8a0` registers, then the seat watchers `0x4f8cc0` and `0x4f932a` register, on
    /// the player and on each cached bag (`0x467e70`), on the object's own, in that order at one
    /// seat. A bag seat's run rescans `bags` as it is built, in field order.
    pub(crate) fn placed_values(
        &self,
        guid: u64,
        kind: ObjectType,
        fields: &ObjectFields,
        block: &Notified,
        bags: &mut impl std::ops::DerefMut<Target = BagCache>,
    ) -> Vec<(Place, Run)> {
        if block.is_quiet() {
            return Vec::new();
        }
        let old_of = |index: u16, now: u32| block.edge(index).map_or(now, |(old, _)| old);
        let place = |range: std::ops::Range<u16>, list: List| block.place(range, list);
        let mut out: Vec<(Place, Run)> = Vec::new();
        match kind {
            ObjectType::Item | ObjectType::Container if self.ours(fields) => {
                let entry = fields.object_entry().unwrap_or(0);
                let mut notices = Vec::new();
                if let Some(at) = place(FIELD_OBJECT_ENTRY..FIELD_OBJECT_ENTRY + 1, List::Type) {
                    let old = old_of(FIELD_OBJECT_ENTRY, entry);
                    notices.push((
                        at,
                        ItemNotice::Entry {
                            guid,
                            old,
                            new: entry,
                            new_cached: self.items.template(entry, 0, Ask::Read).is_some(),
                        },
                    ));
                }
                if let Some(at) = place(
                    FIELD_ITEM_STACK_COUNT..FIELD_ITEM_STACK_COUNT + 1,
                    List::Type,
                ) {
                    notices.push((at, ItemNotice::StackCount { guid, entry }));
                }
                if let Some(at) = place(
                    FIELD_ITEM_SPELL_CHARGES..FIELD_ITEM_SPELL_CHARGES + 5,
                    List::Type,
                ) {
                    notices.push((at, ItemNotice::SpellCharges { guid, entry }));
                }
                // `0x5d9a90`: a record missing reads flags 0 and passes; the owner must be the
                // active player, found live (`0x5d9acd`, `0x5d9ae8`).
                let charter = self
                    .items
                    .template(entry, 0, Ask::Read)
                    .is_some_and(|t| t.flags & ITEM_FLAG_CHARTER != 0);
                if let Some(at) = place(
                    FIELD_ITEM_ENCHANTMENT..FIELD_ITEM_ENCHANTMENT + 21,
                    List::Type,
                ) {
                    if !charter && self.in_world() {
                        notices.push((at, ItemNotice::Enchantment { guid, entry }));
                    }
                }
                out.extend(notices.into_iter().map(|(at, n)| (at, self.run(n, bags))));
                // `0x5d96e0`: the force-red bit (`0x10`) moved (`0x5d9722`) on an item the active
                // player, found live, wears in slots 0 to 18 of its list (`0x5d97a1`-`0x5d97a8`).
                let force_red_moved = block
                    .edge(FIELD_ITEM_FLAGS)
                    .is_some_and(|(old, new)| (old ^ new) & 0x10 != 0);
                if let Some(at) = place(FIELD_ITEM_FLAGS..FIELD_ITEM_FLAGS + 1, List::Type) {
                    let me = self.me.and_then(|g| (self.lookup)(g));
                    let worn = me.is_some_and(|me| (0..19).any(|n| seat_guid(me, n) == guid));
                    if force_red_moved && worn {
                        out.push((at, Run::alerts()));
                    }
                }
            }
            _ => {}
        }
        // `0x5d97c0` on any item, ours or not: whatever it finds, it ends in the recompute
        // (`0x5d97fb`, `0x5d9829` and the fall-through all reach `0x5d9920`).
        if matches!(kind, ObjectType::Item | ObjectType::Container) {
            if let Some(at) = place(FIELD_ITEM_DURABILITY..FIELD_ITEM_DURABILITY + 1, List::Type) {
                out.push((at, Run::alerts()));
            }
        }
        // A bag's own seats, watched while it is in the bag cache (`0x4f932a`, `0x4f9299`).
        if kind == ObjectType::Container {
            let count = fields.container_num_slots().unwrap_or(0);
            for j in 0..bags.watched(guid) {
                let lo = FIELD_CONTAINER_SLOT_1 + 2 * u16::from(j);
                let Some(at) = place(lo..lo + 2, List::Object) else {
                    continue;
                };
                // A seat past the bag's count reads empty (`0x4f9106`).
                let now = if u32::from(j) < count {
                    fields.container_slot(j).unwrap_or(0)
                } else {
                    0
                };
                let was = guid_of(old_of(lo, now as u32), old_of(lo + 1, (now >> 32) as u32));
                // `0x4f90d0`: a changed seat unlocks its item (`0x4f912c`) and recounts; changed or
                // not, the bag's `BAG_UPDATE` (`0x4f918e`).
                let mut run = Run {
                    bags: vec![BagEvent::Raise(bags.number(self.me, guid))],
                    ..Run::default()
                };
                if was != now {
                    run.notice = Some(ItemNotice::Seat {
                        old: self.entry_of(was),
                        new: self.entry_of(now),
                    });
                    run.unlocks.extend(unlock_of(now));
                }
                out.push((at, run));
            }
        }
        // `0x5dee30` on another player's visible item: the rebuilds and the recompute ahead of
        // its test for the active player (`0x5dee70`-`0x5dee7a`, `0x5dee82`); the rest is the
        // active player's.
        if kind == ObjectType::Player && self.me != Some(guid) {
            for i in 0..19u8 {
                if VISIBLE_WATCHED & (1 << i) == 0 {
                    continue;
                }
                let base = FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR + 12 * u16::from(i);
                if let Some(at) = place(base..base + 12, List::Type) {
                    out.push((at, self.run(ItemNotice::ForeignVisible, bags)));
                }
            }
        }
        if kind == ObjectType::Player && self.me == Some(guid) {
            for i in 0..19u8 {
                if VISIBLE_WATCHED & (1 << i) == 0 {
                    continue;
                }
                let base = FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR + 12 * u16::from(i);
                let Some(at) = place(base..base + 12, List::Type) else {
                    continue;
                };
                let new = fields.player_visible_item_entry(i).unwrap_or(0);
                let notice = ItemNotice::Visible {
                    old: old_of(base + 2, new),
                    new,
                };
                out.push((at, self.run(notice, bags)));
            }
            for seat in 0..113u8 {
                let lo = FIELD_PLAYER_INV_SLOT_HEAD + 2 * u16::from(seat);
                let Some(at) = place(lo..lo + 2, List::Object) else {
                    continue;
                };
                let now = seat_guid(fields, seat);
                let was = guid_of(old_of(lo, now as u32), old_of(lo + 1, (now >> 32) as u32));
                // `0x5ddcf0`, registered ahead of the seat watchers (`0x5dd8a0`): the item now in
                // a changed seat unlocks (`0x5ddd50`), and a bank seat signals
                // `PLAYERBANKSLOTS_CHANGED` (`0x5ddd55`-`0x5ddd6e`).
                if inventory_watched(seat) {
                    let mut run = Run::default();
                    if was != now {
                        run.unlocks.extend(unlock_of(now));
                    }
                    if (39..=68).contains(&seat) {
                        run.bags.push(BagEvent::BankSlots);
                    }
                    out.push((at, run));
                }
                match seat_watcher(seat) {
                    // `0x4f8ec0`: no equality test; a container's items, each found live, then the
                    // rescan (`0x4f8f66`).
                    Some(SeatWatcher::Bag) => {
                        let entries = (self.lookup)(now)
                            .filter(|f| f.is_container())
                            .map(|bag| {
                                let n = bag.container_num_slots().unwrap_or(0).min(36) as u8;
                                (0..n)
                                    .filter_map(|j| bag.container_slot(j))
                                    .filter_map(|g| self.entry_of(g))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let run = Run {
                            notice: Some(ItemNotice::Bag { entries }),
                            bags: bags.rescan(fields, &self.lookup),
                            ..Run::default()
                        };
                        out.push((at, run));
                    }
                    // `0x4f8db0`: a changed seat unlocks its item (`0x4f8e15`) and recounts;
                    // changed or not, the keyring's `BAG_UPDATE(-2)` (`0x4f8e8a`) or the
                    // backpack's through `0x4f9370` (`0x4f8ea6`).
                    Some(SeatWatcher::Item) => {
                        let bag = if seat >= 81 {
                            BagEvent::Update(-2)
                        } else {
                            BagEvent::Raise(bags.number(self.me, guid))
                        };
                        let mut run = Run {
                            bags: vec![bag],
                            ..Run::default()
                        };
                        if was != now {
                            run.notice = Some(ItemNotice::Seat {
                                old: self.entry_of(was),
                                new: self.entry_of(now),
                            });
                            run.unlocks.extend(unlock_of(now));
                        }
                        out.push((at, run));
                    }
                    None => {}
                }
            }
        }
        out.sort_by_key(|&(at, _)| at);
        out
    }

    /// The run of an item type watcher behind `notice`: the unlock its handler opens with, the
    /// `BAG_UPDATE` it raises ([`Self::item_bag`]) and the unit signals it ends in
    /// ([`Self::signals`]). The stack count's (`0x5d9400`) unlocks its entry or the item
    /// (`0x5d94af`, `0x5d94ca`) and raises (`0x5d94ff`); the entry's raises once its record is
    /// cached (`0x5d9685`), the enchantment's always (`0x5d9b1b`).
    pub(crate) fn run(&self, notice: ItemNotice, bags: &BagCache) -> Run {
        let mut run = Run {
            signals: self.signals(&notice),
            ..Run::default()
        };
        match notice {
            ItemNotice::StackCount { guid, entry } => {
                run.unlocks
                    .extend(self.entry_unlock(guid, entry, Walk::Stack));
                run.bags.extend(self.item_bag(guid, bags));
                // `0x5d9520`: the record's inventory type (`0x5d9ff0`, `[rec+0x2c]`, 0 uncached)
                // is ammunition.
                run.alerts = self
                    .items
                    .template(entry, 0, Ask::Read)
                    .is_some_and(|t| t.inventory_type == INVTYPE_AMMO);
            }
            ItemNotice::Entry {
                guid,
                new_cached: true,
                ..
            } => run.bags.extend(self.item_bag(guid, bags)),
            ItemNotice::Enchantment { guid, .. } => {
                run.bags.extend(self.item_bag(guid, bags));
                run.alerts = true;
            }
            ItemNotice::Visible { .. } | ItemNotice::ForeignVisible => run.alerts = true,
            _ => {}
        }
        run.notice = Some(notice);
        run
    }

    /// A first create's record set-up ([`Self::created`], [`Self::created_signal`]): the notice,
    /// unlock and `BAG_UPDATE` for our item ([`Self::set_up`]), then the owner's signal for any.
    pub(crate) fn created_run(&self, guid: u64, fields: &ObjectFields, bags: &BagCache) -> Run {
        let mut run = Run {
            notice: self.created(guid, fields),
            signals: self.created_signal(fields).into_iter().collect(),
            ..Run::default()
        };
        if let Some(ItemNotice::Record { entry, .. }) = run.notice {
            self.set_up(&mut run, guid, entry, bags);
        }
        run
    }

    /// A destroy's run ([`Self::destroyed`]), for our item.
    pub(crate) fn destroyed_run(&self, guid: u64) -> Option<Run> {
        self.destroyed(guid).map(|n| Run {
            signals: self.signals(&n),
            notice: Some(n),
            ..Run::default()
        })
    }

    /// A first create of an item: the record set up at once when cached (`0x5d8300` into
    /// `0x5d8440`), for our item while in the world.
    pub(crate) fn created(&self, guid: u64, fields: &ObjectFields) -> Option<ItemNotice> {
        let entry = fields.object_entry()?;
        (self.ours(fields) && self.in_world() && self.items.template(entry, 0, Ask::Read).is_some())
            .then_some(ItemNotice::Record { guid, entry })
    }

    /// A destroy or out-of-range release of `guid`, read before the object goes.
    pub(crate) fn destroyed(&self, guid: u64) -> Option<ItemNotice> {
        let fields = (self.lookup)(guid).filter(|f| self.ours(f))?;
        Some(ItemNotice::Destroyed {
            guid,
            entry: fields.object_entry().unwrap_or(0),
        })
    }

    /// The record set-up's own part on our item (`0x5d8530`-`0x5d85e8`): the arrival's unlock
    /// (`0x5d8590`, `0x5d85ab`) ahead of the recount, and the `BAG_UPDATE` behind the quest log's
    /// ask (`0x5d85e8`).
    fn set_up(&self, run: &mut Run, guid: u64, entry: u32, bags: &BagCache) {
        run.unlocks
            .extend(self.entry_unlock(guid, entry, Walk::Arrival));
        run.bags.extend(self.item_bag(guid, bags));
    }

    /// The unlock of a record set-up or a stack-count write: with the record cached and stacking
    /// past 1 (`[rec+0x60] > 1`, `0x5d857b`, `0x5d947e`), the walk over the entry's items when the
    /// active player is found (`0x5d857d`, `0x5d949c`), else none; otherwise `UnlockItem` on the
    /// item alone (`0x5d85ab`, `0x5d94ca`).
    fn entry_unlock(&self, guid: u64, entry: u32, walk: Walk) -> Option<Unlock> {
        let stacks = self
            .items
            .template(entry, 0, Ask::Read)
            .is_some_and(|t| t.stackable > 1);
        if !stacks {
            return unlock_of(guid);
        }
        let me = self.me.and_then(|g| (self.lookup)(g))?;
        Some(Unlock::Entry(kin(me, &self.lookup, walk, entry)))
    }

    /// `0x4f9480(guid)`: an item found (`0x4f949c`) whose owner is the active player (`0x4f94b8`)
    /// raises `BAG_UPDATE` for its `ITEM_FIELD_CONTAINED` (`0x4f94cf` → `0x4f9370`); else nothing.
    fn item_bag(&self, guid: u64, bags: &BagCache) -> Option<BagEvent> {
        let item = (self.lookup)(guid).filter(|f| self.ours(f))?;
        let contained = item.item_contained().unwrap_or(0);
        Some(BagEvent::Raise(bags.number(self.me, contained)))
    }
}

impl<'a, F> Watch<'a, F>
where
    F: Fn(u64) -> Option<&'a ObjectFields>,
{
    /// The unit signals a notice's handler ends in: `NotifyItemSlotChanged` ([`Self::slot_changed`])
    /// closes the destroy (`0x5d87c1`), the stack count's (`0x5d950e`), the entry's once its record
    /// is cached (`0x5d9694`) or answered (`0x5d96d5`), and the enchantment's (`0x5d9b2a`). The
    /// record set-up's signal is [`Self::created_signal`]'s and [`Self::set_up_run`]'s.
    pub(crate) fn signals(&self, notice: &ItemNotice) -> Vec<FieldNotice> {
        match *notice {
            ItemNotice::Destroyed { guid, .. }
            | ItemNotice::StackCount { guid, .. }
            | ItemNotice::EntryRecord { guid, .. }
            | ItemNotice::Enchantment { guid, .. }
            | ItemNotice::Entry {
                guid,
                new_cached: true,
                ..
            } => self.slot_changed(guid),
            _ => Vec::new(),
        }
    }

    /// `NotifyItemSlotChanged` (`0x4c7180`) on the item `guid`: its flat seat in the active
    /// player's array, else its bag's (`ITEM_FIELD_CONTAINED`, searched unless it is the player,
    /// `0x4c721c`). A seat below 23 signals `UNIT_INVENTORY_CHANGED` with `"player"` (`0x4c7265`,
    /// `0x4c72e0`) and ends; a bank seat, 39-68, signals `PLAYERBANKSLOTS_CHANGED` with `"player"`
    /// (`0x4c726a`-`0x4c728d`); then anything but the first signals `UNIT_INVENTORY_CHANGED` for a
    /// live item whose entry is the active player's `PLAYER_AMMO_ID` (`0x4c7298`, `0x4c72cd`).
    fn slot_changed(&self, guid: u64) -> Vec<FieldNotice> {
        let signal = FieldNotice::Player {
            id: id::UNIT_INVENTORY_CHANGED,
        };
        // No active player, nothing (`0x4c71ab`).
        let Some((me_guid, me)) = self.me.and_then(|g| Some((g, (self.lookup)(g)?))) else {
            return Vec::new();
        };
        let item = (self.lookup)(guid).filter(|f| f.is_item());
        let seat_of = |g: u64| (0..113u8).find(|&n| seat_guid(me, n) == g);
        let seat = seat_of(guid).or_else(|| {
            let bag = item?.item_contained().unwrap_or(0);
            (bag != me_guid).then(|| seat_of(bag)).flatten()
        });
        if seat.is_some_and(|n| n < 23) {
            return vec![signal];
        }
        let mut out = Vec::new();
        if seat.is_some_and(|n| (39..=68).contains(&n)) {
            out.push(FieldNotice::Player {
                id: id::PLAYERBANKSLOTS_CHANGED,
            });
        }
        let ammo = me.player_ammo_id().unwrap_or(0);
        let entry = item.map(|f| f.object_entry().unwrap_or(0));
        if entry == Some(ammo) {
            out.push(signal);
        }
        out
    }

    /// The record set-up's last act (`0x5d85ed`-`0x5d8606`), at a first create whose record is
    /// cached (`0x5d8300`): `UNIT_INVENTORY_CHANGED` for each token of the item's owner,
    /// whoever's the item, while in the world (`0x5d8504`).
    pub(crate) fn created_signal(&self, fields: &ObjectFields) -> Option<FieldNotice> {
        let entry = fields.object_entry()?;
        (self.in_world() && self.items.template(entry, 0, Ask::Read).is_some())
            .then(|| owner_signal(fields))
            .flatten()
    }

    /// The create set-up's callback `0x5d8390` on `guid`, as its record answers: it finds the item
    /// (mask 2) and finishes its set-up (`0x5d8440`) while in the world (`0x5d84ff`), one of ours
    /// as an [`ItemNotice::Record`] with its unlock and `BAG_UPDATE`, and anyone's with its owner's
    /// signal at the end (`0x5d85ed`-`0x5d8606`). An item gone since runs nothing.
    pub(crate) fn set_up_run(&self, guid: u64, entry: u32, bags: &BagCache) -> Run {
        let Some(f) = (self.lookup)(guid).filter(|f| f.is_item()) else {
            return Run::default();
        };
        if !self.in_world() {
            return Run::default();
        }
        let mut run = Run {
            notice: self.ours(f).then_some(ItemNotice::Record { guid, entry }),
            signals: owner_signal(f).into_iter().collect(),
            ..Run::default()
        };
        if run.notice.is_some() {
            self.set_up(&mut run, guid, entry, bags);
        }
        run
    }

    /// An entry change's callback `0x5d96b0` on `guid`, as its record answers, ungated: the new
    /// entry's slots recount (`0x5d96bd`), then its `BAG_UPDATE` (`0x5d96c9`) and its slot run
    /// (`0x5d96d5`).
    pub(crate) fn entry_run(&self, guid: u64, entry: u32, bags: &BagCache) -> Run {
        Run {
            notice: Some(ItemNotice::EntryRecord { guid, entry }),
            signals: self.slot_changed(guid),
            bags: self.item_bag(guid, bags).into_iter().collect(),
            ..Run::default()
        }
    }
}

/// `UnlockItem` on `guid`, which a zero guid skips (`0x49542d`).
fn unlock_of(guid: u64) -> Option<Unlock> {
    (guid != 0).then_some(Unlock::Item(guid))
}

/// `0x515e50(&owner, 0xba)` (`0x5d8606`): the event for each token naming `ITEM_FIELD_OWNER`.
fn owner_signal(fields: &ObjectFields) -> Option<FieldNotice> {
    let guid = fields.item_owner().filter(|&g| g != 0)?;
    Some(FieldNotice::Signal {
        guid,
        id: id::UNIT_INVENTORY_CHANGED,
    })
}

fn guid_of(lo: u32, hi: u32) -> u64 {
    u64::from(lo) | (u64::from(hi) << 32)
}

/// The guid in flat seat `n` of the player's array (`PLAYER_FIELD_INV_SLOT_HEAD + 2n`).
fn seat_guid(fields: &ObjectFields, seat: u8) -> u64 {
    match seat {
        0..=22 => fields.player_inv_slot(seat),
        23..=38 => fields.player_pack_slot(seat - 23),
        39..=62 => fields.player_bank_slot(seat - 39),
        63..=68 => fields.player_bank_bag_slot(seat - 63),
        69..=80 => fields.player_buyback_slot(seat - 69),
        81..=112 => fields.player_keyring_slot(seat - 81),
        _ => None,
    }
    .unwrap_or(0)
}
