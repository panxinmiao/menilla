//! Pinned631 ordinary merchant window over the canonical object and item-template owners.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{casting_inventory::CastingInventory as Items, query_cache::Ask};
use benilla_protocol::{
    messages::{buy_result, sell_result, VendorItem},
    ObjectFields,
};
use benilla_ui::script::{ItemStatsHead, MerchantItem};
const STOCK_UNLIMITED: u32 = u32::MAX;
pub(crate) const NPC_FLAG_REPAIR: u32 = 0x4000;
pub(crate) const BUYBACK_SLOT_FIRST: u32 = 69;
const BUY_SILENT: u8 = 6;
pub(crate) mod calls;
pub(crate) mod live;
pub(crate) mod net;
pub(crate) use net::{Notice, Placed};
pub(crate) mod prices;
#[cfg(test)]
mod tests;
#[derive(Default)]
pub(crate) struct Tables {
    pub(crate) repairs: Option<benilla_formats::DurabilityTables>,
}
impl Tables {
    pub(crate) fn load(chain: &mut benilla_formats::Chain) -> Self {
        Self {
            repairs: benilla_formats::load_durability_tables(chain)
                .map_err(|e| log::warn!("ui_merchant: durability tables failed to load: {e:#}"))
                .ok(),
        }
    }
}
fn item_link(id: u32, name: &str, quality: u32) -> String {
    super::inventory::item_link_full(id, 0, 0, 0, name, quality)
}
/// The open vendor, the cell `[0xbddfa0]` a close clears, and the list cache `0xc4c4a0` of the
/// last `SMSG_LIST_INVENTORY` with its guid `[0xc4d498]`, which every list writes (`0x5db9c7`) and
/// only the world reset zeroes (`0x5e2515`): a close keeps them.
#[derive(Default)]
pub(crate) struct MerchantOpen {
    pub(crate) vendor: Option<u64>,
    /// The list cache's guid, which `SMSG_BUY_ITEM` matches (`0x5dcf20`).
    pub(crate) listed: Option<u64>,
    /// In wire order, which is the 1-based display order.
    pub(crate) items: Vec<VendorItem>,
    /// The row records `GetMerchantItemInfo` asked for and is waiting on (`0xbddfb0`): each miss
    /// counts one (`0x4faf23`), each answer one down (`0x4fb0f9`), and a list starts it at 0
    /// (`0x4fad88`).
    pub(crate) pending: u32,
    /// The cascade's reset, owed from its item's push ([`MerchantOpen::settle_world_reset`]).
    pub(crate) world_reset: bool,
}

impl MerchantOpen {
    pub(crate) fn open(&mut self, vendor: u64, items: Vec<VendorItem>) {
        self.settle_world_reset();
        self.vendor = Some(vendor);
        self.listed = Some(vendor);
        self.items = items;
        self.pending = 0;
    }

    #[cfg(test)]
    pub(crate) fn is_open(&self) -> bool {
        self.vendor.is_some()
    }

    /// The row at a 1-based index: `CMSG_BUY_ITEM` buys by its entry, not by its vendor slot.
    pub(crate) fn row_at(&self, index_1based: u32) -> Option<&VendorItem> {
        index_1based
            .checked_sub(1)
            .and_then(|i| self.items.get(i as usize))
    }

    /// `SMSG_BUY_ITEM`'s new count for the row at 1-based vendor `slot`, answering its item, or
    /// `None` with no such row; the bought item itself arrives as an object create.
    pub(crate) fn update_stock(&mut self, slot: u32, new_count: u32) -> Option<u32> {
        let it = self.items.iter_mut().find(|it| it.slot == slot)?;
        it.current_count = new_count;
        Some(it.entry)
    }

    /// Zero every row of `entry`, as the reference's `ITEM_ALREADY_SOLD` arm writes 0 (`0x5dcdbf`)
    /// into each matching row of its 128-row cache (`0x5dcdcd`); how many it zeroed.
    pub(crate) fn sold_out(&mut self, entry: u32) -> usize {
        let mut rows = 0;
        for it in self.items.iter_mut().filter(|it| it.entry == entry) {
            it.current_count = 0;
            rows += 1;
        }
        rows
    }

    /// A client-side close (`0x4fadf0`): the cell alone; the list cache stays.
    pub(crate) fn clear(&mut self) {
        self.vendor = None;
    }

    /// The disconnect clear, the world reset's zeroed cache guid (`0x5e2515`) with it.
    pub(crate) fn clear_session(&mut self) {
        self.clear();
        self.listed = None;
        self.items.clear();
        self.world_reset = Default::default();
    }
}

impl MerchantOpen {
    pub(crate) fn owe_world_reset(&mut self) {
        self.world_reset = true;
    }
    pub(crate) fn settle_world_reset(&mut self) {
        if std::mem::take(&mut self.world_reset) {
            self.vendor = None;
            self.items.clear();
        }
    }
    pub(crate) fn row_answered(&mut self) -> bool {
        self.pending = self.pending.saturating_sub(1);
        self.pending == 0 && self.vendor.is_some()
    }
}

fn buy_error_key(reason: u8) -> Option<&'static str> {
    Some(match reason {
        // One arm (`0x5dcdee`) for both; only code 1 also zeroes the row.
        buy_result::ITEM_ALREADY_SOLD | buy_result::ITEM_SOLD_OUT => "ERR_VENDOR_SOLD_OUT", // 0x23
        buy_result::NOT_ENOUGH_MONEY => "ERR_NOT_ENOUGH_MONEY", // 0x25, speaks line 0x28
        buy_result::SELLER_DONT_LIKE_YOU => "ERR_VENDOR_HATES_YOU", // 0x22
        buy_result::DISTANCE_TOO_FAR => "ERR_VENDOR_TOO_FAR",   // 0x24
        BUY_SILENT => return None,
        buy_result::CANT_CARRY_MORE => "ERR_ITEM_MAX_COUNT", // 0x12, speaks line 0x1e
        buy_result::RANK_REQUIRE => "ERR_CANT_EQUIP_RANK",   // 0x05
        buy_result::REPUTATION_REQUIRE => "ERR_CANT_EQUIP_REPUTATION", // 0x06
        _ => "ERR_ITEM_NOT_FOUND",                           // 0x17, the switch's default
    })
}

fn sell_error_key(reason: u8) -> Option<&'static str> {
    Some(match reason {
        sell_result::CANT_FIND_ITEM => "ERR_ITEM_NOT_FOUND", // 0x17
        sell_result::CANT_SELL_ITEM => "ERR_VENDOR_NOT_INTERESTED", // 0x21
        sell_result::CANT_FIND_VENDOR => "ERR_VENDOR_HATES_YOU", // 0x22
        sell_result::YOU_DONT_OWN_THAT_ITEM => "ERR_NOT_OWNER", // 0x1b
        sell_result::ONLY_EMPTY_BAG => "ERR_DESTROY_NONEMPTY_BAG", // 0x0b
        _ => return None,
    })
}

fn resolve_item(
    item: &VendorItem,
    items: &Items,
    icons: Option<&benilla_formats::ItemDisplayCatalog>,
    ask: Ask<'_>,
) -> MerchantItem {
    let template = items.template(item.entry, 0, ask);
    let name = template.map(|t| t.name.clone());
    let stats = template.map(|t| ItemStatsHead {
        quality: t.quality,
        inventory_type: t.inventory_type,
        class: t.class,
        subclass: t.subclass,
        dmg_min: t.dmg_min,
        dmg_max: t.dmg_max,
        dmg_type: t.dmg_type,
        delay_ms: t.delay_ms,
        armor: t.armor,
        block: t.block,
        sell_price: t.sell_price,
    });
    let texture = icons
        .and_then(|i| i.get(item.display_id))
        .and_then(|d| d.icon.clone());
    let num_available = if item.current_count == STOCK_UNLIMITED {
        -1
    } else {
        item.current_count as i32
    };
    // `GetMerchantItemLink`'s link, built as the reference's `0x52adb0` builds it; a vendor row
    // has no enchant or random property.
    let link = template.map(|t| item_link(item.entry, &t.name, t.quality));
    MerchantItem {
        name,
        texture,
        price: item.price,
        quantity: item.buy_count,
        num_available,
        item_id: item.entry,
        stats,
        link,
        max_stack: template.map(|t| t.stackable),
    }
}

fn buyback_order(store: &benilla_protocol::ObjectFields) -> Vec<u8> {
    let mut v: Vec<(u8, u32)> = (0..12u8)
        .filter_map(|i| {
            let guid = store.player_buyback_slot(i).unwrap_or(0);
            let price = store.player_buyback_price(i).unwrap_or(0);
            (guid != 0 && price != 0).then(|| (i, store.player_buyback_timestamp(i).unwrap_or(0)))
        })
        .collect();
    v.sort_by_key(|&(_, ts)| ts);
    v.into_iter().map(|(i, _)| i).collect()
}

fn resolve_buyback(
    idx: u8,
    store: &benilla_protocol::ObjectFields,
    objects: &(impl super::casting_inventory::walk::ItemObjects + ?Sized),
    items: &Items,
    (icons, rolls): (
        Option<&benilla_formats::ItemDisplayCatalog>,
        super::inventory::items::RollCatalogs<'_>,
    ),
    ask: Ask<'_>,
) -> MerchantItem {
    let guid = store.player_buyback_slot(idx).unwrap_or(0);
    let obj = objects.object(guid);
    let entry = obj.and_then(|o| o.object_entry()).unwrap_or(0);
    let quantity = obj.and_then(|o| o.item_stack_count()).unwrap_or(1).max(1);
    let template = items.template(entry, 0, ask);
    // The name is the object's full name, `CGItem_C::GetFullName` (`0x4fb42a` → `0x5d8bc0`): the
    // record's with its random-property suffix, none on a wrapped item.
    let property = obj.map_or(0, |o| super::inventory::object_link_numbers(o, template).1);
    let name = template.map(|t| rolls.name(&t.name, property));
    let stats = template.map(|t| ItemStatsHead {
        quality: t.quality,
        inventory_type: t.inventory_type,
        class: t.class,
        subclass: t.subclass,
        dmg_min: t.dmg_min,
        dmg_max: t.dmg_max,
        dmg_type: t.dmg_type,
        delay_ms: t.delay_ms,
        armor: t.armor,
        block: t.block,
        sell_price: t.sell_price,
    });
    let display_id = template.map(|t| t.display_info_id).unwrap_or(0);
    let texture = icons
        .and_then(|i| i.get(display_id))
        .and_then(|d| d.icon.clone());
    MerchantItem {
        name,
        texture,
        price: store.player_buyback_price(idx).unwrap_or(0),
        quantity,
        num_available: 0,
        item_id: entry,
        stats,
        // No link: 1.12 has no `GetBuybackItemLink`, and the buyback click is a bare
        // `BuybackItem(this:GetID())` (`MerchantFrame.lua:358-361`).
        link: None,
        // No max stack: `GetMerchantItemMaxStack` indexes the merchant list, and a buyback row
        // is bought whole.
        max_stack: None,
    }
}

fn item_repair_cost(
    guid: u64,
    objects: &(impl super::casting_inventory::walk::ItemObjects + ?Sized),
    items: &Items,
    tables: &benilla_formats::DurabilityTables,
    discount: f64,
) -> u32 {
    let Some(obj) = objects.object(guid) else {
        return 0;
    };
    if obj.item_flags().unwrap_or(0) & benilla_protocol::messages::ITEM_DYNFLAG_WRAPPED != 0 {
        return 0;
    }
    let cur = obj.item_durability().unwrap_or(0);
    let max = obj.item_max_durability().unwrap_or(0);
    let entry = obj.object_entry().unwrap_or(0);
    if max == 0 || cur >= max || entry == 0 {
        return 0;
    }
    let points = max - cur;
    let Some(t) = items.template(entry, guid, Ask::Read) else {
        return 0;
    };
    let (level, quality, class, subclass) = (t.item_level, t.quality, t.class, t.subclass);
    tables.repair_cost(points, level, quality, class, subclass, discount)
}

fn repair_all(
    store: &benilla_protocol::ObjectFields,
    objects: &(impl super::casting_inventory::walk::ItemObjects + ?Sized),
    items: &Items,
    tables: Option<&benilla_formats::DurabilityTables>,
    discount: f64,
) -> (u32, bool) {
    let worn = (0..19u8).map(|i| store.player_inv_slot(i).unwrap_or(0));
    let pack = (0..16u8).map(|i| store.player_pack_slot(i).unwrap_or(0));
    let bagged = (19..23u8)
        .filter_map(|i| objects.object(store.player_inv_slot(i).unwrap_or(0)))
        .flat_map(|bag| {
            let n = bag.container_num_slots().unwrap_or(0).min(36) as u8;
            (0..n).map(move |j| bag.container_slot(j).unwrap_or(0))
        });
    let (mut total, mut damaged) = (0u64, false);
    for guid in worn.chain(pack).chain(bagged).filter(|&g| g != 0) {
        let Some(obj) = objects.object(guid) else {
            continue;
        };
        let wrapped =
            obj.item_flags().unwrap_or(0) & benilla_protocol::messages::ITEM_DYNFLAG_WRAPPED != 0;
        let max = obj.item_max_durability().unwrap_or(0);
        if wrapped || max == 0 {
            continue;
        }
        damaged |= obj.item_durability().unwrap_or(0) < max;
        if let Some(t) = tables {
            total += u64::from(item_repair_cost(guid, objects, items, t, discount));
        }
    }
    (total.min(u64::from(u32::MAX)) as u32, damaged)
}

pub(super) fn vendor_repairs(vendor: Option<(u64, &ObjectFields)>) -> bool {
    vendor.is_some_and(|(_, store)| store.unit_npc_flags() & NPC_FLAG_REPAIR != 0)
}
