//! Pinned631 one container-slot derivation and instance cooldown.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{casting_inventory::CastingInventory, query_cache::Ask};
use super::find_equip_slot;
use benilla_protocol::ItemInfo;
use benilla_ui::script::{ContainerSlot, ItemRead};
pub(crate) trait PetitionRead {
    fn tooltip_view(
        &self,
        id: u32,
        guid: u64,
        names: &super::super::names::NameCache,
        ask: Ask<'_>,
    ) -> Option<benilla_ui::script::PetitionSlotView>;
}
pub(super) fn resolve_slot(
    guid: u64,
    held: &(impl super::ItemObjects + ?Sized),
    items: &CastingInventory,
    icons: Option<&benilla_formats::ItemDisplayCatalog>,
    rolls: super::items::RollCatalogs,
    cooldown: Option<(&super::super::spells::Cooldowns, std::time::Instant, f64)>,
    spells: Option<&benilla_formats::SpellCatalog>,
    names: &super::super::names::NameCache,
    petitions: Option<&dyn PetitionRead>,
    // The class's `ChrClasses.dbc` relic flag, which decides slot 17 for every fit-rule read.
    has_relic_slot: bool,
) -> Option<ContainerSlot> {
    if guid == 0 {
        return None;
    }
    // The enchant and lifetime (`SMSG_ITEM_TIME_UPDATE`) countdowns, in whole seconds.
    let countdowns = held.countdowns(guid);
    let enchant_ms: [Option<u64>; super::items::ENCHANT_SLOTS] =
        std::array::from_fn(|s| countdowns.and_then(|c| c.enchant_remaining_display_ms(s as u32)));
    let duration_ms = countdowns.and_then(|c| c.lifetime_remaining_display_ms());
    // A guid whose create has not landed: the reference finds no item object (`0x6228a0` returns
    // NULL), so `GetContainerItemInfo` pushes nothing (`0x4f96dc`, `0x4f96e0`, `0x4f9810`) and
    // the slot reads empty.
    let fields = held.object(guid)?;
    // What the getters read of it as they run, read here the same way.
    let live = super::live::LiveItem::object(fields, guid, items, icons, rolls);
    let (entry, count, durability, readable, creator, flags, already_bound, enchant_lines) = (
        fields.object_entry().unwrap_or(0),
        live.stack_count().unwrap_or(1),
        live.durability(),
        // `GetContainerItemInfo`'s readable flag (`0x4f97ba`).
        live.readable(),
        // The creator's name for "<Made by %s>" and "Written by %s", `None` until the
        // name query answers. The tooltip build asks it in its call
        // ([`benilla_ui::script::RecordAsk::ItemBuildName`]).
        fields
            .item_creator()
            .filter(|&g| g != 0)
            .and_then(|g| names.resolve_player(g, Ask::Read).map(str::to_string)),
        // The tooltip's unlocked (0x4) and wrapped (0x8) bits.
        fields.item_flags().unwrap_or(0),
        // `0x5da2c0`: soulbound, or carrying a binding enchant, off the raw descriptor.
        super::items::already_bound(
            fields,
            super::items::record_flags(items, fields.object_entry().unwrap_or(0), guid),
            rolls.enchants,
        ),
        // All seven enchant slots with charges and countdowns: our own items stream whole,
        // where others' carry two slots.
        super::items::enchant_lines(
            (0..7).map(|s| {
                (
                    s,
                    fields.item_enchant(s).unwrap_or(0),
                    fields.item_enchant_charges(s),
                    enchant_ms[usize::from(s)],
                )
            }),
            rolls.enchants,
        ),
    );
    let gift_creator = super::items::gift_creator_name(fields, names);
    let (creator_guid, gift_creator_guid) = super::items::creator_guids(fields);
    let field_duration = fields.item_duration().unwrap_or(0);
    // A container's filled seats, which `ClickTradeButton` counts (`0x4bff50`).
    let occupied_seats = fields.is_container().then(|| {
        let n = fields.container_num_slots().unwrap_or(0).min(36) as u8;
        (0..n)
            .filter(|&j| fields.container_slot(j).is_some_and(|g| g != 0))
            .count() as u32
    });
    // The guid rides every shape, so the slot's lock reads from its first push.
    if entry == 0 {
        return Some(ContainerSlot {
            guid,
            ..Default::default()
        });
    }
    // Only read, as `GetContainerItemInfo` reads it (`0x4f978b`): the item's create asked.
    let template: Option<ItemInfo> = items.template(entry, guid, Ask::Read).cloned();
    let Some(t) = template else {
        // Asked (or a cached negative); show the slot occupied while the answer is in flight.
        return Some(ContainerSlot {
            durability: None,
            guid,
            uncached_link: live.uncached_link(),
            item_id: entry,
            count,
            readable,
            creator,
            gift_creator,
            creator_guid,
            gift_creator_guid,
            flags,
            already_bound,
            occupied_seats,
            enchants: enchant_lines,
            duration_ms,
            field_duration,
            ..Default::default()
        });
    };
    Some(ContainerSlot {
        uncached_link: None,
        use_fork: super::records::use_fork(&t, flags, fields.item_text_id().unwrap_or(0)),
        item_class: live.class(),
        bonding: t.bonding,
        use_spell: t.use_spell.map_or(0, |u| u.spell_id),
        // A charter's guild name and master, keyed by the petition id the server puts in
        // enchantment slot 0 (`PetitionsHandler.cpp:126`), where the reference reads it
        // (`0x5ef337`) and its enchant lines skip it (`0x52c9e0`). The tooltip build asks it.
        // The signature count rides beside the id (`0x52ba51`).
        petition: (t.flags & benilla_protocol::messages::ITEM_FLAG_CHARTER != 0)
            .then(|| {
                let id = fields.item_enchant(0).unwrap_or(0);
                let view = petitions?.tooltip_view(id as u32, guid, names, Ask::Read)?;
                Some(benilla_ui::script::PetitionSlotView {
                    signatures: fields.item_petition_signatures(),
                    ..view
                })
            })
            .flatten(),
        texture: live.texture(),
        count,
        durability,
        quality: live.quality(),
        inventory_type: live.inventory_type(),
        item_id: entry,
        // `GetContainerItemLink` links the object (`0x4f997f` → `0x52ae00`); the tooltip reads its
        // name back off it.
        link: live.link(),
        guid,
        readable,
        creator,
        gift_creator,
        creator_guid,
        gift_creator_guid,
        flags,
        already_bound,
        occupied_seats,
        enchants: enchant_lines,
        duration_ms,
        field_duration,
        equip_slots: find_equip_slot(t.inventory_type, has_relic_slot),
        bar_placeable: t.placeable_on_action_bar(),
        consumable: t.is_consumable(),
        spell_0: t.has_spell_0(),
        // The tooltip's charges lines (`0x52d9e9`) and the sell price's charge scale
        // (`0x52e43d`) read them (`flds+0x28`).
        spell_charges: std::array::from_fn(|i| fields.item_spell_charges(i as u8).unwrap_or(0)),
        cooldown: cooldown.and_then(|(cooldowns, now, ui_now)| {
            use_cooldown(
                &t,
                entry,
                fields.item_spell_charges(0).unwrap_or(0),
                cooldowns,
                spells,
                now,
                ui_now,
            )
        }),
    })
}

pub(crate) fn use_cooldown(
    t: &ItemInfo,
    entry: u32,
    charges_left: i32,
    cooldowns: &super::super::spells::Cooldowns,
    spells: Option<&benilla_formats::SpellCatalog>,
    now: std::time::Instant,
    ui_now: f64,
) -> Option<(i64, u32, bool)> {
    if t.charges_depleted(charges_left) {
        return None;
    }
    let u = t.use_spell?;
    let sd = spells.and_then(|s| s.get(u.spell_id));
    Some(
        cooldowns
            .info_item(u.spell_id, entry, u.category, sd, now)
            .ui_triple(now, ui_now)
            .unwrap_or((0, 0, true)),
    )
}
