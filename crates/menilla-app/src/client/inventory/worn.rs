//! Pinned631 equipment/ammo slots and weapon-enchant reads.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{casting_inventory::CastingInventory, query_cache::Ask};
use super::find_equip_slot;
use benilla_protocol::ObjectFields;
use benilla_ui::script::{InvSlotView, ItemRead};
const EQUIPMENT_SLOT_MAINHAND: u8 = 15;
const EQUIPMENT_SLOT_OFFHAND: u8 = 16;
const TEMP_ENCHANTMENT_SLOT: u8 = 1;
fn slot_view(
    held: &dyn super::ItemObjects,
    items: &CastingInventory,
    icons: Option<&benilla_formats::ItemDisplayCatalog>,
    rolls: super::items::RollCatalogs,
    names: &super::super::names::NameCache,
    // `ItemSubClass.dbc`, for the count gate below; absent, every bag counts 0.
    sub_classes: Option<&benilla_formats::ItemSubClassCatalog>,
    // The player's `ChrClasses.dbc` relic flag, which decides `find_equip_slot`'s INVSLOT 17.
    has_relic_slot: bool,
    guid: u64,
) -> Option<InvSlotView> {
    let countdowns = held.countdowns(guid);
    let enchant_ms: [Option<u64>; super::items::ENCHANT_SLOTS] =
        std::array::from_fn(|s| countdowns.and_then(|c| c.enchant_remaining_display_ms(s as u32)));
    let duration_ms = countdowns.and_then(|c| c.lifetime_remaining_display_ms());
    let obj = held.object(guid)?;
    let entry = obj.object_entry()?;
    // What the getters read of it as they run, read here the same way.
    let live = super::live::LiveItem::object(obj, guid, items, icons, rolls);
    let count = live.stack_count().unwrap_or(1).max(1);
    // `OBJECT_FIELD_TYPE & TYPEMASK_CONTAINER`, read off the object as `GetInventoryItemCount`'s
    // first fork reads it (`0x4c87a6`).
    let is_container = obj.is_container();
    let content_guids: Vec<u64> = {
        let slots = obj.container_num_slots().unwrap_or(0).min(36) as u8;
        (0..slots).filter_map(|s| obj.container_slot(s)).collect()
    };
    let durability = live.durability();
    // `ITEM_FIELD_FLAGS`, for its wrapped (0x08) and force-red (0x10) bits.
    let flags = obj.item_flags().unwrap_or(0);
    // Soulbound or carrying a binding enchant (`0x5da2c0`), read off the raw descriptor, never off
    // the enchant lines below.
    let already_bound = super::items::already_bound(
        obj,
        super::items::record_flags(items, entry, guid),
        rolls.enchants,
    );
    // Only read: the tooltip build asks the creator in its call
    // ([`benilla_ui::script::RecordAsk::ItemBuildName`]).
    let creator = obj
        .item_creator()
        .filter(|&g| g != 0)
        .and_then(|g| names.resolve_player(g, Ask::Read).map(str::to_string));
    let gift_creator = super::items::gift_creator_name(obj, names);
    let (creator_guid, gift_creator_guid) = super::items::creator_guids(obj);
    // All seven enchant slots: our own gear streams as item objects, where an inspected player's
    // descriptor carries only two.
    let enchants = super::items::enchant_lines(
        (0..7).map(|s| {
            (
                s,
                obj.item_enchant(s).unwrap_or(0),
                obj.item_enchant_charges(s),
                enchant_ms[usize::from(s)],
            )
        }),
        rolls.enchants,
    );
    // Only read, as the inventory getters read it (`0x4c8a0a`, `0x4c8d34`): the item's create asked.
    let t = items.template(entry, guid, Ask::Read);
    let (equip_slots, kind, bar_placeable, consumable) = match t {
        Some(t) => (
            find_equip_slot(t.inventory_type, has_relic_slot),
            (t.class, t.subclass),
            t.placeable_on_action_bar(),
            t.is_consumable(),
        ),
        None => (Vec::new(), (0, 0), false, false),
    };
    // A container counts its contents' stacks when its subclass's `DisplayFlags` has 0x4, else 0
    // (`GetInventoryItemCount` `0x4c8680`: `0x4c881a`, summed by `0x622130`); the bit is on Soul
    // Bag (1/1) and the Quiver class (11/0..3) only, so a plain bag shows no count.
    let counts_contents = sub_classes.is_some_and(|c| c.display_flags(kind.0, kind.1) & 0x4 != 0);
    let contents_count = is_container.then(|| {
        if counts_contents {
            content_guids
                .iter()
                .filter_map(|&g| held.object(g))
                .map(|o| o.item_stack_count().unwrap_or(1).max(1))
                .sum()
        } else {
            0
        }
    });
    Some(InvSlotView {
        roll: Default::default(),
        inventory_type: live.cached().then(|| live.inventory_type()),
        bonding: t.map_or(0, |t| t.bonding),
        // A container's filled seats, which `ClickTradeButton` counts (`0x4bff50`).
        occupied_seats: is_container
            .then(|| content_guids.iter().filter(|&&g| g != 0).count() as u32),
        use_spell: t.and_then(|t| t.use_spell).map_or(0, |u| u.spell_id),
        spell_0: t.is_some_and(benilla_protocol::ItemInfo::has_spell_0),
        spell_charges: std::array::from_fn(|i| obj.item_spell_charges(i as u8).unwrap_or(0)),
        use_fork: t.map_or(Default::default(), |t| {
            super::records::dispatch_fork(t, flags, obj.item_text_id().unwrap_or(0))
        }),
        item_id: entry,
        icon: live.texture(),
        count,
        contents_count,
        quality: live.quality().map_or(0, |q| q as i32),
        // The item object's name (`0x5d8bc0`): the roll's suffix, unless it is wrapped.
        name: live.name(),
        // `GetInventoryItemLink` links the player's own item object (`0x4c8ce2` → `0x52ae00`),
        // its record cached or not.
        uncached_link: live.uncached_link(),
        link: live.link(),
        durability,
        flags,
        already_bound,
        guid,
        equip_slots,
        bar_placeable,
        consumable,
        creator,
        gift_creator,
        creator_guid,
        gift_creator_guid,
        enchants,
        duration_ms,
        field_duration: obj.item_duration().unwrap_or(0),
    })
}

pub(crate) fn worn_slot_view(
    me: &ObjectFields,
    held: &dyn super::ItemObjects,
    items: &CastingInventory,
    icons: Option<&benilla_formats::ItemDisplayCatalog>,
    rolls: super::items::RollCatalogs,
    names: &super::super::names::NameCache,
    sub_classes: Option<&benilla_formats::ItemSubClassCatalog>,
    classes: Option<&benilla_formats::ChrClasses>,
    slot: usize,
) -> Option<InvSlotView> {
    let view = |guid: u64, has_relic_slot: bool| {
        slot_view(
            held,
            items,
            icons,
            rolls,
            names,
            sub_classes,
            has_relic_slot,
            guid,
        )
    };
    match slot {
        0 => ammo_view(me, held, items, icons, rolls),
        1..=23 => {
            let guid = me.player_inv_slot(slot as u8 - 1).filter(|&g| g != 0)?;
            let has_relic_slot = me
                .unit_class()
                .is_some_and(|c| classes.is_some_and(|t| t.has_relic_slot(u32::from(c))));
            view(guid, has_relic_slot)
        }
        // A bank bag slot holds a bag; the relic flag decides INVSLOT 17 alone.
        64..=69 => view(
            me.player_bank_bag_slot((slot - 64) as u8)
                .filter(|&g| g != 0)?,
            false,
        ),
        _ => None,
    }
}

pub(crate) fn worn_keys(
    me: &ObjectFields,
    held: &dyn super::ItemObjects,
) -> benilla_ui::script::WornKeys {
    std::array::from_fn(|slot| match slot {
        0 => me.player_ammo_id().filter(|&id| id != 0).map(|id| (0, id)),
        _ => {
            let guid = me.player_inv_slot(slot as u8 - 1).filter(|&g| g != 0)?;
            Some((guid, held.object(guid)?.object_entry()?))
        }
    })
}

fn ammo_view(
    me: &ObjectFields,
    held: &dyn super::ItemObjects,
    items: &CastingInventory,
    icons: Option<&benilla_formats::ItemDisplayCatalog>,
    rolls: super::items::RollCatalogs,
) -> Option<InvSlotView> {
    let ammo_id = me.player_ammo_id().filter(|&id| id != 0)?;
    let live = super::live::LiveItem::record(ammo_id, Default::default(), items, icons, rolls);
    Some(InvSlotView {
        uncached_link: None,
        inventory_type: live.cached().then(|| live.inventory_type()),
        durability: None,
        flags: 0,
        // Ammo has no item object, only its template, so there is no bind to read.
        already_bound: false,
        bonding: 0,
        occupied_seats: None,
        use_spell: 0,
        use_fork: Default::default(),
        item_id: ammo_id,
        icon: live.texture(),
        count: ammo_count(me, held, ammo_id),
        // `GetInventoryItemCount`'s `PLAYER_AMMO_ID` leg, before the container fork.
        contents_count: None,
        quality: live.quality().map_or(0, |q| q as i32),
        name: live.name(),
        link: live.link(),
        roll: Default::default(),
        // The ammo leg names the ammo by entry, never by an item object (`0x4c7509`): no guid
        // to lock, and no equip slots, as `CursorCanGoInSlot(0)` answers held ammo alone.
        guid: 0,
        equip_slots: Vec::new(),
        bar_placeable: false,
        consumable: false,
        creator: None,
        gift_creator: None,
        creator_guid: 0,
        gift_creator_guid: 0,
        // No ammo instance streams, only its template id: no enchants, no countdown.
        enchants: Vec::new(),
        duration_ms: None,
        field_duration: 0,
        spell_0: false,
        spell_charges: [0; 5],
    })
}

pub(crate) fn weapon_enchants(
    me: &ObjectFields,
    held: &dyn super::ItemObjects,
) -> [Option<benilla_ui::script::WeaponEnchant>; 2] {
    [EQUIPMENT_SLOT_MAINHAND, EQUIPMENT_SLOT_OFFHAND].map(|slot0| weapon_enchant(me, held, slot0))
}

fn weapon_enchant(
    me: &ObjectFields,
    held: &dyn super::ItemObjects,
    slot0: u8,
) -> Option<benilla_ui::script::WeaponEnchant> {
    let guid = me.player_inv_slot(slot0)?;
    // The deadline read, not the tooltip's: an elapsed timer answers 0, not "no timer".
    let remaining_ms = held
        .countdowns(guid)
        .and_then(|c| c.enchant_deadline_ms(u32::from(TEMP_ENCHANTMENT_SLOT)));
    let obj = held.object(guid)?;
    obj.item_enchant(TEMP_ENCHANTMENT_SLOT)?;
    Some(benilla_ui::script::WeaponEnchant {
        remaining_ms,
        charges: obj.item_enchant_charges(TEMP_ENCHANTMENT_SLOT),
    })
}

fn ammo_count(me: &ObjectFields, held: &dyn super::ItemObjects, ammo_id: u32) -> u32 {
    let mut n = 0;
    let mut add = |guid: Option<u64>| {
        if let Some(o) = guid.and_then(|g| held.object(g)) {
            if o.object_entry() == Some(ammo_id) {
                n += o.item_stack_count().unwrap_or(1);
            }
        }
    };
    for i in 0..16u8 {
        add(me.player_pack_slot(i));
    }
    for b in 19..23u8 {
        if let Some(bag) = me.player_inv_slot(b).and_then(|g| held.object(g)) {
            let slots = bag.container_num_slots().unwrap_or(0).min(36) as u8;
            for s in 0..slots {
                if let Some(o) = bag.container_slot(s).and_then(|g| held.object(g)) {
                    if o.object_entry() == Some(ammo_id) {
                        n += o.item_stack_count().unwrap_or(1);
                    }
                }
            }
        }
    }
    n
}

/// The 0-based equipment slots of `0x4c7ee0`'s 11 worn regions, in `0x806eb8`'s order: head,
/// shoulders, chest, waist, legs, feet, wrists, hands, main hand, off hand and ranged.
const ALERT_REGIONS: [u8; 11] = [0, 2, 4, 5, 6, 7, 8, 9, 15, 16, 17];

/// What the alert recompute `0x4c7ee0` reads off the active player `me`, each item found through
/// `items`: the item in each worn region's slot (`0x6228a0`), its record's flags as cached
/// (`records`, 0 uncached), and its temporary enchantment's milliseconds left (`left`, by guid);
/// and with `PLAYER_AMMO_ID` set (`[+0xe68]+0x102c`, `0x4c7f53`), the carried count of that
/// ammunition (`0x622130(id, 0)`, `0x4c7f73`).
pub(crate) fn alert_inputs(
    me: &ObjectFields,
    items: &(impl super::ItemObjects + ?Sized),
    records: &CastingInventory,
    left: impl Fn(u64) -> u32,
) -> benilla_ui::script::AlertInputs {
    let worn = ALERT_REGIONS.map(|slot| {
        let guid = me.player_inv_slot(slot).filter(|&g| g != 0)?;
        let item = items.object(guid).filter(|f| f.is_item())?;
        let record_flags = item
            .object_entry()
            .and_then(|entry| records.template(entry, 0, Ask::Read))
            .map_or(0, |t| t.flags);
        Some(benilla_ui::script::AlertItem {
            flags: item.item_flags().unwrap_or(0),
            durability: item.item_durability().unwrap_or(0),
            max_durability: item.item_max_durability().unwrap_or(0),
            record_flags,
            temp_enchant: item.item_enchant(TEMP_ENCHANTMENT_SLOT).unwrap_or(0) as u32,
            temp_enchant_left_ms: left(guid),
        })
    });
    let ammo = me
        .player_ammo_id()
        .filter(|&id| id != 0)
        .map(|id| super::count_of(me, items, id, super::InventoryScope::DEFAULT));
    benilla_ui::script::AlertInputs { worn, ammo }
}
