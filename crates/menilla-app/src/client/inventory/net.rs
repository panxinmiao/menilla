//! Pinned631 packet/descriptor places for inventory's actual owners.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::{
    casting_inventory::{CastingInventory, InventoryLanded, InventoryWait},
    query_cache::Ask,
};
use super::{equip_error, watch, Inventory, Tables};
use benilla_protocol::SessionEvent;
use crossbeam_channel::Sender;
use menilla_session::{
    world::{ObjectNotice, ObjectWorld},
    ClientCommand,
};
#[derive(Clone, Debug)]
pub(crate) enum Notice {
    Run(watch::Run),
    Error(equip_error::EquipError),
}
#[derive(Clone, Debug)]
pub(crate) struct Placed {
    pub(crate) range: u16,
    pub(crate) object: bool,
    pub(crate) notice: Notice,
}
pub(crate) fn deactivate(
    objects: &ObjectWorld,
    items: &CastingInventory,
    guid: u64,
) -> Option<Notice> {
    let fields = &objects.object(guid)?.fields;
    if !fields.is_item() {
        return None;
    }
    let watch = watch::Watch {
        me: objects.active_player(),
        lookup: |g| objects.object(g).map(|o| &o.fields),
        items,
    };
    let mut run = watch.destroyed_run(guid).unwrap_or_default();
    run.cursor = Some(guid);
    Some(Notice::Run(run))
}
impl Inventory {
    pub(crate) fn event(
        &mut self,
        event: &SessionEvent,
        objects: &ObjectWorld,
        items: &CastingInventory,
        tables: &Tables,
    ) -> Option<Vec<Notice>> {
        let mut out = Vec::new();
        match *event {
            SessionEvent::ItemName { entry, ref name } => self.item_names.file(entry, name.clone()),
            SessionEvent::BindPoint { area } => self.home_bind = Some(area),
            SessionEvent::Proficiency {
                item_class,
                subclass_mask,
            } => {
                self.proficiencies.insert(item_class, subclass_mask);
            }
            SessionEvent::ItemTime { item_guid, seconds } => {
                if objects
                    .object(item_guid)
                    .is_some_and(|o| o.fields.is_item())
                {
                    self.countdowns
                        .entry(item_guid)
                        .or_default()
                        .set_lifetime(seconds);
                }
            }
            SessionEvent::ItemEnchantTime {
                item_guid,
                slot,
                seconds,
            } => {
                if objects
                    .object(item_guid)
                    .is_some_and(|o| o.fields.is_item())
                {
                    self.countdowns
                        .entry(item_guid)
                        .or_default()
                        .set_enchant(slot, seconds);
                } else if objects.active_player().is_some() {
                    self.pending_enchant_times.push((item_guid, slot, seconds));
                }
            }
            SessionEvent::InventoryFailure {
                reason,
                required_level,
                item_guid,
                item2_guid,
                bag_slot,
            } => {
                out.push(Notice::Error(equip_error::EquipError {
                    reason,
                    required_level,
                    bag_family: if reason == 16 {
                        equip_error::bag_family_name(
                            objects
                                .active_player()
                                .and_then(|g| objects.object(g))
                                .map(|o| &o.fields),
                            bag_slot,
                            objects,
                            items,
                            tables.bag_families.as_ref(),
                        )
                    } else {
                        None
                    },
                    unlocks: [item_guid, item2_guid],
                }));
            }
            SessionEvent::OpenContainer { item } => out.push(Notice::Run(watch::Run {
                bags: self
                    .bags
                    .opens(objects.active_player(), item)
                    .into_iter()
                    .map(watch::BagEvent::Open)
                    .collect(),
                ..Default::default()
            })),
            SessionEvent::Connected { .. } | SessionEvent::Disconnected { .. } => {
                self.pending_enchant_times.clear();
                self.countdowns.clear();
                self.locks.clear();
            }
            _ => return None,
        }
        Some(out)
    }
    pub(crate) fn replay_enchant_times(&mut self, guid: u64) {
        let mut i = 0;
        while i < self.pending_enchant_times.len() {
            if self.pending_enchant_times[i].0 == guid {
                let (_, slot, seconds) = self.pending_enchant_times.remove(i);
                self.countdowns
                    .entry(guid)
                    .or_default()
                    .set_enchant(slot, seconds);
            } else {
                i += 1;
            }
        }
    }
    pub(crate) fn object_notice(
        &mut self,
        n: &ObjectNotice,
        objects: &ObjectWorld,
        items: &CastingInventory,
        commands: &Sender<ClientCommand>,
    ) -> Vec<Placed> {
        let source = watch::Watch {
            me: objects.active_player(),
            lookup: |g| objects.object(g).map(|o| &o.fields),
            items,
        };
        match n {
            ObjectNotice::CreateHook(guid) => {
                let Some(fields) = objects
                    .object(*guid)
                    .map(|o| &o.fields)
                    .filter(|f| f.is_item())
                else {
                    return Vec::new();
                };
                self.countdowns.entry(*guid).or_default();
                if let Some(entry) = fields.object_entry() {
                    if items.template(entry, *guid, Ask::Event(commands)).is_none() {
                        items.wait_for(entry, InventoryWait::SetUp(*guid));
                    }
                }
                let run = source.created_run(*guid, fields, &self.bags);
                if run.notice.is_some() {
                    self.replay_enchant_times(*guid);
                }
                vec![Placed {
                    range: 0,
                    object: false,
                    notice: Notice::Run(run),
                }]
            }
            ObjectNotice::Field {
                guid,
                kind,
                index,
                notify,
                ..
            }
            | ObjectNotice::FieldVisit {
                guid,
                kind,
                index,
                notify,
                ..
            } => {
                let Some(fields) = objects.object(*guid).map(|o| &o.fields) else {
                    return Vec::new();
                };
                let mut cache = &mut self.bags;
                source
                    .placed_values(
                        *guid,
                        *kind,
                        fields,
                        &watch::Notified {
                            first: &|r| notify.first_changed_visit(r),
                            edge: &|i| notify.edge(i),
                            visit: *index,
                        },
                        &mut cache,
                    )
                    .into_iter()
                    .map(|((_visit, range, list), run)| Placed {
                        range,
                        object: list == watch::List::Object,
                        notice: Notice::Run(run),
                    })
                    .collect()
            }
            ObjectNotice::Destroyed(guid) => {
                self.countdowns.remove(guid);
                vec![Placed {
                    range: 0,
                    object: false,
                    notice: Notice::Run(watch::Run::freeing(watch::Freed::Items(vec![*guid]))),
                }]
            }
            _ => Vec::new(),
        }
    }
    /// Engine-owned answer work still runs while no world VM is installed.
    pub(crate) fn answer_without_vm(
        &mut self,
        answer: InventoryLanded,
        objects: &ObjectWorld,
        items: &CastingInventory,
    ) -> bool {
        match answer.callback {
            InventoryWait::SetUp(_) | InventoryWait::Entry(_) => {
                self.record_run(answer, objects, items);
            }
            InventoryWait::Swap => {
                for (index, _) in self.pending_equips.parked_on(answer.entry) {
                    self.pending_equips.take(index);
                }
            }
            InventoryWait::AutoEquip
            | InventoryWait::Ammo
            | InventoryWait::Tooltip
            | InventoryWait::TryOn => {}
            _ => return false,
        }
        true
    }
    pub(crate) fn record_run(
        &mut self,
        answer: InventoryLanded,
        objects: &ObjectWorld,
        items: &CastingInventory,
    ) -> Option<watch::Run> {
        let source = watch::Watch {
            me: objects.active_player(),
            lookup: |g| objects.object(g).map(|o| &o.fields),
            items,
        };
        match answer.callback {
            InventoryWait::SetUp(guid) if answer.known => {
                let run = source.set_up_run(guid, answer.entry, &self.bags);
                if run.notice.is_some() {
                    self.replay_enchant_times(guid);
                }
                Some(run)
            }
            InventoryWait::Entry(guid) if answer.known => {
                Some(source.entry_run(guid, answer.entry, &self.bags))
            }
            _ => None,
        }
    }
}
