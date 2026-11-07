//! Pinned631 merchant getters, with every descriptor and cache read at the call.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{inventory, relations::LiveRelations};
use super::*;
use benilla_ui::script::{
    live::LiveAsk, BuybackRowQuery, ItemRepairCostQuery, MerchantHead, MerchantHeadQuery,
    MerchantRowQuery, RepairAllCostQuery, RepairCostQuery,
};
use menilla_session::world::ObjectWorld;
pub(crate) struct MerchantReads<'a> {
    pub(crate) open: &'a MerchantOpen,
    pub(crate) objects: &'a ObjectWorld,
    pub(crate) items: &'a Items,
    pub(crate) icons: Option<&'a benilla_formats::ItemDisplayCatalog>,
    pub(crate) tables: &'a Tables,
    pub(crate) rolls: inventory::items::RollCatalogs<'a>,
    pub(crate) relations: LiveRelations<'a>,
}
impl MerchantReads<'_> {
    pub(crate) fn player(&self) -> Option<(u64, &ObjectFields)> {
        let guid = self.objects.active_player()?;
        Some((guid, &self.objects.object(guid)?.fields))
    }
    fn vendor(&self) -> Option<(u64, &ObjectFields)> {
        let guid = self.open.vendor?;
        Some((guid, &self.objects.object(guid)?.fields))
    }
    pub(crate) fn discount(&self, player: &ObjectFields) -> f64 {
        let (Some((guid, store)), Some(me)) = (self.vendor(), self.relations.me()) else {
            return 0.0;
        };
        super::prices::vendor_price_discount(
            &self.relations.get(),
            &self.relations.unit_of(guid, store),
            &me,
            player,
        )
    }
    fn head(&self) -> MerchantHead {
        if self.open.vendor.is_none() {
            return MerchantHead::default();
        }
        MerchantHead {
            open: true,
            items: self.open.items.len(),
            buyback: self.player().map_or(0, |(_, p)| buyback_order(p).len()),
            can_repair: vendor_repairs(self.vendor()),
        }
    }
    pub(crate) fn own_repair_cost(&self, guid: u64) -> u32 {
        self.tables.repairs.as_ref().map_or(0, |t| {
            item_repair_cost(guid, self.objects, self.items, t, 0.0)
        })
    }
    pub(crate) fn repair_cost(&self, bag: i64, slot: u32) -> u32 {
        let (Some((_, player)), Some(slot0), Some(tables)) = (
            self.player(),
            slot.checked_sub(1).and_then(|s| u8::try_from(s).ok()),
            self.tables.repairs.as_ref(),
        ) else {
            return 0;
        };
        inventory::slot_guid(player, bag, slot0, self.objects).map_or(0, |guid| {
            item_repair_cost(
                guid,
                self.objects,
                self.items,
                tables,
                self.discount(player),
            )
        })
    }
    pub(crate) fn repair_all(&self) -> Option<(u32, bool)> {
        let (true, Some((_, player))) = (vendor_repairs(self.vendor()), self.player()) else {
            return None;
        };
        Some(super::repair_all(
            player,
            self.objects,
            self.items,
            self.tables.repairs.as_ref(),
            self.discount(player),
        ))
    }
    /// The four repair-click arms and RepairAll's purse test use wrapping u32 sums.
    pub(crate) fn repair_refuses(&self, guids: impl IntoIterator<Item = u64>) -> bool {
        let Some((_, player)) = self.player() else {
            return false;
        };
        let discount = self.discount(player);
        let cost = guids.into_iter().filter(|&g| g != 0).fold(0u32, |sum, g| {
            sum.wrapping_add(self.tables.repairs.as_ref().map_or(0, |t| {
                item_repair_cost(g, self.objects, self.items, t, discount)
            }))
        });
        cost > player.player_money().unwrap_or(0)
    }
    pub(crate) fn answer(&self, ask: &mut LiveAsk<'_>) -> bool {
        ask.answer(|_: &MerchantHeadQuery| Some(self.head()))
            || ask.answer(|q: &MerchantRowQuery| {
                Some(
                    self.open
                        .vendor
                        .and(self.open.items.get(q.0))
                        .map(|it| resolve_item(it, self.items, self.icons, Ask::Read)),
                )
            })
            || ask.answer(|q: &BuybackRowQuery| {
                Some(self.player().and_then(|(_, player)| {
                    buyback_order(player).get(q.0).map(|&slot| {
                        resolve_buyback(
                            slot,
                            player,
                            self.objects,
                            self.items,
                            (self.icons, self.rolls),
                            Ask::Read,
                        )
                    })
                }))
            })
            || ask.answer(|_: &RepairAllCostQuery| Some(self.repair_all()))
            || ask.answer(|q: &RepairCostQuery| Some(self.repair_cost(q.bag, q.slot)))
            || ask.answer(|q: &ItemRepairCostQuery| Some(self.own_repair_cost(q.0)))
    }
}
