//! Pinned631 call-place containers and equipment reads; no cached slots.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{casting_inventory::CastingInventory, query_cache::Ask};
use super::{
    has_key, keyring_size, Inventory, ItemObjects, BAG_SLOT_FIRST, BANK_BAG_ID_FIRST,
    BANK_CONTAINER, BANK_SLOTS, KEYRING_CONTAINER, KEYRING_SLOTS, PACK_SLOTS,
};
use benilla_protocol::ObjectFields;
use benilla_ui::script::{
    live::LiveAsk, BagGuidQuery, BagHead, BagItemsQuery, BagQuery, BagSlotQuery, ContainerSlot,
    HasKeyQuery, LiveReader, WeaponEnchantQuery, WornKeysQuery, WornSlotQuery,
};
const CONTAINERS: [i64; 13] = [-2, -1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
pub(crate) struct BagReads<'a> {
    pub(crate) objects: &'a menilla_session::world::ObjectWorld,
    pub(crate) inventory: &'a Inventory,
    pub(crate) items: &'a CastingInventory,
    pub(crate) icons: Option<&'a benilla_formats::ItemDisplayCatalog>,
    pub(crate) rolls: super::items::RollCatalogs<'a>,
    pub(crate) spells: Option<&'a super::super::actions::Spells>,
    pub(crate) names: &'a super::super::names::NameCache,
    pub(crate) petitions: Option<&'a dyn super::slots::PetitionRead>,
    pub(crate) clock: super::super::clock::UiClockReading,
    pub(crate) classes: Option<&'a benilla_formats::ChrClasses>,
    pub(crate) sub_classes: Option<&'a benilla_formats::ItemSubClassCatalog>,
    pub(crate) cooldowns: Option<&'a super::super::spells::Cooldowns>,
}
/// One container's head and the guids its slots hold, as the lookups find them.
struct Held {
    head: BagHead,
    /// 1-based slot to guid, 0 for an empty slot.
    guids: Vec<u64>,
}

impl BagReads<'_> {
    fn player(&self) -> Option<&ObjectFields> {
        self.objects
            .object(self.objects.active_player()?)
            .map(|o| &o.fields)
    }
    /// Container `bag` as the bag lookup finds it (`0x4f93e0`): the player's own arrays for the
    /// backpack, the vault and the keyring, a bag item's container object for 1-10; `None` for
    /// an empty bag slot or an id past them.
    fn held(&self, me: &ObjectFields, held: &dyn ItemObjects, bag: i64) -> Option<Held> {
        let own = |n: u8, at: &dyn Fn(u8) -> Option<u64>| -> Vec<u64> {
            (0..n).map(|i| at(i).unwrap_or(0)).collect()
        };
        let bag_item = |bag_guid: Option<u64>| -> Option<Held> {
            let bag_guid = bag_guid.filter(|&g| g != 0)?;
            // A bag whose object has not streamed is held with no slots.
            let (entry, num_slots, guids) = match held.object(bag_guid) {
                Some(f) => {
                    let n = f.container_num_slots().unwrap_or(0);
                    let guids = (0..n.min(36) as u8)
                        .map(|j| f.container_slot(j).unwrap_or(0))
                        .collect();
                    (f.object_entry().unwrap_or(0), n, guids)
                }
                None => (0, 0, Vec::new()),
            };
            // `GetBagName` only reads (`0x4fa75e`).
            let name = (entry != 0)
                .then(|| self.items.template(entry, bag_guid, Ask::Read))
                .flatten()
                .map(|t| t.name.clone());
            Some(Held {
                head: BagHead { num_slots, name },
                guids,
            })
        };
        match bag {
            0 => Some(Held {
                head: BagHead {
                    num_slots: u32::from(PACK_SLOTS),
                    name: None,
                },
                guids: own(PACK_SLOTS, &|i| me.player_pack_slot(i)),
            }),
            1..=4 => bag_item(me.player_inv_slot(BAG_SLOT_FIRST + bag as u8 - 1)),
            BANK_CONTAINER => Some(Held {
                head: BagHead {
                    num_slots: u32::from(BANK_SLOTS),
                    name: None,
                },
                guids: own(BANK_SLOTS, &|i| me.player_bank_slot(i)),
            }),
            5..=10 => bag_item(me.player_bank_bag_slot((bag - BANK_BAG_ID_FIRST) as u8)),
            // Sized by the level ladder stock `GetKeyRingSize` (`ContainerFrame.lua:773`) reads
            // off `UnitLevel` and the server shares; the slots past it, which the server refuses,
            // hold nothing.
            KEYRING_CONTAINER => {
                let size = keyring_size(me.unit_level().unwrap_or(1));
                let n = size.min(u32::from(KEYRING_SLOTS)) as u8;
                Some(Held {
                    head: BagHead {
                        num_slots: size,
                        name: None,
                    },
                    guids: own(n, &|i| me.player_keyring_slot(i)),
                })
            }
            _ => None,
        }
    }

    /// The item `guid` as its slot shows it; `None` for an empty slot or an unstreamed object.
    fn slot(&self, me: &ObjectFields, held: &dyn ItemObjects, guid: u64) -> Option<ContainerSlot> {
        // The class's relic flag; without client data it is false, an ordinary ranged slot.
        let has_relic_slot = me.unit_class().is_some_and(|c| {
            self.classes
                .as_deref()
                .is_some_and(|t| t.has_relic_slot(u32::from(c)))
        });
        let clock = Some((self.clock.anchor, self.clock.ui_now));
        super::slots::resolve_slot(
            guid,
            held,
            &self.items,
            self.icons.as_deref(),
            self.rolls,
            self.cooldowns
                .zip(clock)
                .map(|(c, (now, ui_now))| (c, now, ui_now)),
            self.spells.as_deref().map(|s| &s.catalog),
            &self.names,
            self.petitions.as_deref(),
            has_relic_slot,
        )
    }

    /// Every occupied slot of every container the player holds, `(bag, slot, guid)`, in the
    /// walk's order.
    fn occupied(&self, me: &ObjectFields, held: &dyn ItemObjects) -> Vec<(i64, u32, u64)> {
        CONTAINERS
            .iter()
            .filter_map(|&bag| Some((bag, self.held(me, held, bag)?)))
            .flat_map(|(bag, h)| {
                h.guids
                    .into_iter()
                    .enumerate()
                    .filter(|&(_, g)| g != 0)
                    .map(move |(j, g)| (bag, j as u32 + 1, g))
            })
            .collect()
    }

    /// `ask` answered off the player's bags as of here; `false` for not one of the family's.
    fn answer_held(&self, me: &ObjectFields, ask: &mut LiveAsk<'_>) -> bool {
        let objects = super::HeldObjects {
            objects: self.objects,
            inventory: self.inventory,
        };
        let objects: &dyn ItemObjects = &objects;
        ask.answer(|q: &BagSlotQuery| {
            Some(self.held(me, objects, q.bag).and_then(|h| {
                let i = usize::try_from(q.slot.checked_sub(1)?).ok()?;
                self.slot(me, objects, *h.guids.get(i)?)
            }))
        }) || ask.answer(|q: &BagQuery| Some(self.held(me, objects, q.0).map(|h| h.head)))
            || ask.answer(|_: &BagItemsQuery| {
                Some(
                    self.occupied(me, objects)
                        .into_iter()
                        .filter_map(|(bag, slot, g)| Some((bag, slot, self.slot(me, objects, g)?)))
                        .collect(),
                )
            })
            || ask.answer(|q: &BagGuidQuery| {
                Some(
                    self.occupied(me, objects)
                        .into_iter()
                        .find(|&(_, _, g)| q.0 != 0 && g == q.0)
                        .and_then(|(bag, slot, g)| Some((bag, slot, self.slot(me, objects, g)?))),
                )
            })
            || ask.answer(|_: &HasKeyQuery| Some(has_key(me, objects, &self.items)))
            || ask.answer(|q: &WornSlotQuery| {
                Some(super::worn::worn_slot_view(
                    me,
                    objects,
                    &self.items,
                    self.icons.as_deref(),
                    self.rolls,
                    &self.names,
                    self.sub_classes.as_deref(),
                    self.classes.as_deref().map(|t| t),
                    q.0,
                ))
            })
            || ask.answer(|_: &WornKeysQuery| Some(super::worn::worn_keys(me, objects)))
            || ask.answer(|_: &WeaponEnchantQuery| Some(super::worn::weapon_enchants(me, objects)))
    }
    pub(crate) fn answer(&self, ask: &mut LiveAsk<'_>) -> bool {
        self.player().is_some_and(|me| self.answer_held(me, ask))
    }
}
impl LiveReader for BagReads<'_> {
    fn read_live(&mut self, ask: &mut LiveAsk<'_>) -> bool {
        self.answer(ask)
    }
}
