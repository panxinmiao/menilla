//! Trade rows share the ordinary item's record, name and enchant lookups.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_protocol::messages::{TradeItem, ITEM_DYNFLAG_WRAPPED};
use benilla_ui::script::{
    ItemRead, ItemRoll, ScriptValue, TradeOpenItem, TradeSlotItem, TradeSlotQuery, UiScript,
};
use menilla_session::ClientCommand;

use super::{state::ENCHANT_SLOT, ClientHost, SharedState};
use crate::client::{
    inventory::{self, items::RollCatalogs, live::LiveItem, watch::TradeTouch},
    query_cache::Ask,
    ClientCatalogs,
};

pub(super) fn slot_view(
    s: &SharedState,
    catalogs: &ClientCatalogs,
    query: &TradeSlotQuery,
) -> Option<TradeSlotItem> {
    let (offer, opposite) = if query.player {
        (&s.trade.own, &s.trade.remote)
    } else {
        (&s.trade.remote, &s.trade.own)
    };
    let row = offer.slots.get(query.slot)?.as_ref()?;
    let roll = ItemRoll {
        enchant: row.perm_enchant,
        property: row.random_prop_id,
        suffix_factor: row.suffix_factor,
    };
    let item = LiveItem::record(
        row.entry,
        roll,
        &s.casting_items,
        catalogs.item_displays.as_ref(),
        RollCatalogs {
            props: catalogs.inventory.random.as_ref(),
            enchants: catalogs.inventory.enchants.as_ref(),
            suffix_template: s.inventory.suffix_template.as_deref(),
        },
    );
    let name_of = |id: u64| {
        (id != 0)
            .then(|| s.names.resolve_player(id, Ask::Read))
            .flatten()
            .map(str::to_string)
    };
    let gift_creator_guid = if row.wrapped { row.gift_creator } else { 0 };
    Some(TradeSlotItem {
        item_id: row.entry,
        name: item.name(),
        texture: item.cached().then(|| {
            item.texture()
                .unwrap_or_else(|| "Interface\\Icons\\INV_Misc_QuestionMark".into())
        }),
        count: row.count.max(1),
        quality: item.quality(),
        inventory_type: item.inventory_type(),
        lock_id: row.lock_id,
        wrapped: row.wrapped,
        gift_creator: name_of(gift_creator_guid),
        gift_creator_guid,
        creator: name_of(row.creator),
        creator_guid: row.creator,
        enchantment: (query.slot == ENCHANT_SLOT && opposite.spell != 0)
            .then(|| catalogs.spells.as_ref()?.catalog.get(opposite.spell))
            .flatten()
            .map(|r| r.name.clone()),
        charges: row.charges,
        durability: (row.durability, row.max_durability),
        link: item.link(),
        roll,
        uncached_link: (query.player && !item.cached()).then(|| {
            inventory::item_link_full(
                row.entry,
                roll.enchant,
                roll.property,
                roll.suffix_factor,
                "",
                1,
            )
        }),
    })
}

fn placed_item(s: &SharedState, guid: u64) -> Option<TradeItem> {
    s.objects.active_player()?;
    let fields = &s.objects.object(guid)?.fields;
    let entry = fields.object_entry()?;
    let template = s.casting_items.template(entry, guid, Ask::Read);
    let (perm_enchant, random_prop_id, suffix_factor) =
        inventory::object_link_numbers(fields, template);
    Some(TradeItem {
        entry,
        display_id: template.map_or(0, |r| r.display_info_id),
        count: fields.item_stack_count().unwrap_or(1),
        wrapped: fields.item_flags().unwrap_or(0) & ITEM_DYNFLAG_WRAPPED != 0,
        gift_creator: fields.item_gift_creator().unwrap_or(0),
        perm_enchant,
        creator: fields.item_creator().unwrap_or(0),
        charges: 0,
        suffix_factor,
        random_prop_id,
        lock_id: 0,
        max_durability: 0,
        durability: 0,
    })
}

pub(super) fn place_item(s: &mut SharedState, item: TradeOpenItem) -> bool {
    let Some((bag, slot)) = inventory::wire_pos(item.bag, item.bag_slot) else {
        return false;
    };
    let Some(row) = placed_item(s, item.guid) else {
        return false;
    };
    let Some(cell) = s.trade.own.slots.get_mut(usize::from(item.slot)) else {
        return false;
    };
    *cell = Some(row);
    s.trade.send_edit(
        &s.commands,
        ClientCommand::SetTradeItem {
            trade_slot: item.slot,
            bag,
            slot,
        },
    );
    true
}

pub(super) fn clear_item(s: &mut SharedState, trade_slot: u8) {
    let Some(cell) = s.trade.own.slots.get_mut(usize::from(trade_slot)) else {
        return;
    };
    *cell = None;
    s.trade
        .send_edit(&s.commands, ClientCommand::ClearTradeItem { trade_slot });
}

impl ClientHost {
    pub(in crate::client) fn trade_touch_here(&mut self, script: &mut UiScript, touch: TradeTouch) {
        let guid = match touch {
            TradeTouch::Gone(guid) | TradeTouch::Changed(guid) => guid,
        };
        let Some((slot, bag, bag_slot)) = script.trade_slot_holding(guid) else {
            return;
        };
        match touch {
            TradeTouch::Gone(_) => {
                clear_item(&mut self.shared.borrow_mut(), slot);
                script.empty_trade_slot(slot);
            }
            TradeTouch::Changed(_) => {
                let row = {
                    let mut s = self.shared.borrow_mut();
                    if !place_item(
                        &mut s,
                        TradeOpenItem {
                            slot,
                            guid,
                            bag,
                            bag_slot,
                        },
                    ) {
                        return;
                    }
                    slot_view(
                        &s,
                        &self.catalogs,
                        &TradeSlotQuery {
                            player: true,
                            slot: usize::from(slot),
                        },
                    )
                };
                if let Some(row) = row {
                    script.replace_trade_slot(slot, row);
                }
            }
        }
        self.inventory_sync_locks(script);
        script.signal_point(self);
    }

    pub(super) fn trade_update(&mut self, script: &mut UiScript, event: &'static str, slot: usize) {
        script.fire_event(event, vec![ScriptValue::Int(slot as i64 + 1)]);
        script.signal_point(self);
    }
}
