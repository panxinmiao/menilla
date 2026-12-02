//! Pinned631 synchronous bag/equipment calls and borrowed VM reads.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    casting_inventory::{InventoryLanded, InventoryWait},
    host::{HostAction, SharedState},
    inventory::{
        self,
        bags::BagReads,
        bind::PendingEquip,
        watch::{self, BagEvent, Freed, ItemNotice, Unlock},
        Notice,
    },
    query_cache::Ask,
    spell_facts::ActualFacts,
    ClientCatalogs, ClientHost,
};
use benilla_ui::script::{
    self, live::LiveAsk, CallTail, ContainerMove, ItemCall, ItemKey, ItemRead, LiveReader,
    RecordAsk, ScriptCall, ScriptValue, UiScript,
};
use menilla_session::ClientCommand;
use std::{cell::RefCell, rc::Rc};

impl super::NativeSession {
    pub(crate) fn cached_item_display(&self, entry: u32) -> Option<u32> {
        self.shared
            .borrow()
            .casting_items
            .held(entry)
            .map(|item| item.display_info_id)
    }

    /// Realm changes also replace the VM's templates and the renderer's appearance records.
    pub(super) fn load_item_templates(
        &mut self,
        realm: &str,
        bindings: &mut impl super::world::WorldHost,
    ) -> anyhow::Result<()> {
        if self.item_template_file.realm() == Some(realm) {
            return Ok(());
        }
        if self.item_template_file.realm().is_some() {
            if let Some(ui) = self.world_ui.as_mut() {
                for entry in self.shared.borrow().casting_items.cached_template_ids() {
                    ui.script.drop_item_template(entry);
                }
            }
            bindings.clear_cached_item_templates();
        }
        let result = self.item_template_file.load_realm(
            realm,
            &mut self.shared.borrow_mut().casting_items,
        );
        let shared = self.shared.borrow();
        for entry in shared.casting_items.cached_template_ids() {
            if let Some(info) = shared.casting_items.held(entry) {
                bindings.cached_item_template(entry, info);
                if let Some(ui) = self.world_ui.as_mut() {
                    ui.host.seat_item_record(&mut ui.script, entry);
                }
            }
        }
        result
    }
}

#[derive(Clone, Debug)]
pub enum InventoryBoundary {
    AutoEquipSound { display_id: u32 },
}

impl InventoryBoundary {
    pub(crate) fn auto_equip_display_id(self) -> u32 {
        let Self::AutoEquipSound { display_id } = self;
        display_id
    }
}

fn rolls<'a>(s: &'a SharedState, c: &'a ClientCatalogs) -> inventory::items::RollCatalogs<'a> {
    inventory::items::RollCatalogs {
        props: c.inventory.random.as_ref(),
        enchants: c.inventory.enchants.as_ref(),
        suffix_template: s.inventory.suffix_template.as_deref(),
    }
}
fn bags<'a>(s: &'a SharedState, c: &'a ClientCatalogs) -> BagReads<'a> {
    BagReads {
        objects: &s.objects,
        inventory: &s.inventory,
        items: &s.casting_items,
        icons: c.item_displays.as_ref(),
        rolls: rolls(s, c),
        spells: c.spells.as_ref(),
        names: &s.names,
        petitions: Some(&s.petitions),
        clock: s.ui_clock.borrow().reading(),
        classes: Some(&c.classes),
        sub_classes: c.item_sub_classes.as_ref(),
        cooldowns: Some(&s.spell_state.cooldowns),
    }
}
fn record(
    s: &SharedState,
    c: &ClientCatalogs,
    entry: u32,
    copy: bool,
) -> Option<inventory::records::OpenView> {
    let t = s.casting_items.template(entry, 0, Ask::Read)?;
    let facts = ActualFacts::from_state(s);
    let me = (!copy)
        .then(|| {
            s.objects
                .active_player()
                .and_then(|g| s.objects.object(g))
                .map(|o| &o.fields)
        })
        .flatten();
    let level = |d: &benilla_formats::SpellDisplay| if copy { 0 } else { facts.level(c, d) };
    let power = |d: &benilla_formats::SpellDisplay| {
        me.map_or(-1, |p| {
            super::spells::power::power_cost_at(
                d,
                p,
                super::spells::SpellLevel::Player(&level),
                &s.spell_state.modifiers,
            )
        })
    };
    let per_second = |d: &benilla_formats::SpellDisplay| {
        super::spells::power::per_second_cost(d, super::spells::SpellLevel::Player(&level))
    };
    Some(inventory::records::open_view(
        t,
        c.spells.as_ref(),
        (!copy).then_some(&s.spell_state.modifiers),
        inventory::records::TokenCaster {
            level: &level,
            power_cost: &power,
            power_per_second: &per_second,
        },
        inventory::records::ViewTables {
            skill_lines: c.skill_lines.as_ref(),
            factions: Some(&c.factions),
            sub_classes: c.item_sub_classes.as_ref(),
            classes: c.inventory.classes.as_ref(),
            icons: c.item_displays.as_ref(),
            areas: c.inventory.areas.as_ref(),
            maps: c.inventory.maps.as_ref(),
        },
        (!copy)
            .then(|| {
                s.inventory
                    .home_bind
                    .and_then(|id| c.inventory.areas.as_ref()?.resolve(id as i32))
            })
            .flatten(),
        me.and_then(|p| p.unit_gender()).unwrap_or(0),
    ))
}
fn item_set(s: &SharedState, c: &ClientCatalogs, id: u32) -> Option<script::LiveItemSet> {
    let facts = ActualFacts::from_state(s);
    let me = s
        .objects
        .active_player()
        .and_then(|g| s.objects.object(g))
        .map(|o| &o.fields);
    let level = |d: &benilla_formats::SpellDisplay| facts.level(c, d);
    let power = |d: &benilla_formats::SpellDisplay| {
        me.map_or(-1, |p| {
            super::spells::power::power_cost_at(
                d,
                p,
                super::spells::SpellLevel::Player(&level),
                &s.spell_state.modifiers,
            )
        })
    };
    let per_second = |d: &benilla_formats::SpellDisplay| {
        super::spells::power::per_second_cost(d, super::spells::SpellLevel::Player(&level))
    };
    inventory::records::item_set_live(
        id,
        c.inventory.sets.as_ref()?,
        &s.inventory.item_names,
        c.spells.as_ref(),
        Some(&s.spell_state.modifiers),
        c.skill_lines.as_ref(),
        inventory::records::TokenCaster {
            level: &level,
            power_cost: &power,
            power_per_second: &per_second,
        },
        me.and_then(|p| p.unit_gender()).unwrap_or(0),
    )
}
/// This reader owns handles, never a RefCell borrow across the VM's Lua.
struct Reader {
    shared: Rc<RefCell<SharedState>>,
    catalogs: Rc<ClientCatalogs>,
}
impl LiveReader for Reader {
    fn read_live(&mut self, ask: &mut LiveAsk<'_>) -> bool {
        let s = self.shared.borrow();
        let c = &self.catalogs;
        if inventory::requirements::answer(&s, c, ask) {
            return true;
        }
        if ask.answer(|q: &script::ItemViewQuery| Some(record(&s, c, q.0, false).map(|v| v.live())))
        {
            return true;
        }
        if ask.answer(|q: &script::ItemSetQuery| {
            c.inventory.sets.as_ref()?;
            Some(item_set(&s, c, q.0))
        }) || ask.answer(|_: &script::BindLocationQuery| {
            Some(
                s.inventory
                    .home_bind
                    .and_then(|id| c.inventory.areas.as_ref()?.resolve(id as i32))
                    .map(str::to_owned),
            )
        }) {
            return true;
        }
        if ask.answer(|_: &script::InventoryAlertInputs| {
            let me = s
                .objects
                .active_player()
                .and_then(|g| s.objects.object(g))
                .map(|o| &o.fields);
            Some(me.map(|p| {
                inventory::worn::alert_inputs(
                    p,
                    &inventory::HeldObjects {
                        objects: &s.objects,
                        inventory: &s.inventory,
                    },
                    &s.casting_items,
                    |g| {
                        s.inventory
                            .countdowns
                            .get(&g)
                            .and_then(|d| d.enchant_remaining_ms(1))
                            .unwrap_or(0) as u32
                    },
                )
            }))
        }) {
            return true;
        }
        bags(&s, c).answer(ask)
    }
}
impl ClientHost {
    fn inventory_reader(&self) -> Reader {
        Reader {
            shared: self.shared.clone(),
            catalogs: self.catalogs.clone(),
        }
    }
    pub(super) fn inventory_sync_locks(&self, script: &UiScript) {
        self.shared.borrow_mut().inventory.capture_vm_locks(script);
    }
    pub(super) fn inventory_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        self.inventory_reader().read_live(ask)
    }
    pub(super) fn inventory_item_read(
        &self,
        key: ItemKey,
        read: &mut dyn FnMut(&dyn ItemRead),
    ) -> bool {
        let s = self.shared.borrow();
        let c = &self.catalogs;
        let classes = inventory::live::ClassNames {
            classes: c.inventory.classes.as_ref(),
            sub_classes: c.item_sub_classes.as_ref(),
        };
        match key {
            ItemKey::Object(guid) => {
                let Some(f) = s.objects.object(guid).map(|o| &o.fields) else {
                    return false;
                };
                read(
                    &inventory::live::LiveItem::object(
                        f,
                        guid,
                        &s.casting_items,
                        c.item_displays.as_ref(),
                        rolls(&s, c),
                    )
                    .with_classes(classes),
                );
            }
            ItemKey::Record { entry, roll } => read(
                &inventory::live::LiveItem::record(
                    entry,
                    roll,
                    &s.casting_items,
                    c.item_displays.as_ref(),
                    rolls(&s, c),
                )
                .with_classes(classes),
            ),
        }
        true
    }
    pub(super) fn with_inventory_reads<R>(
        &self,
        script: &mut UiScript,
        run: impl FnOnce(&mut UiScript) -> R,
    ) -> R {
        script.reading(&mut self.inventory_reader(), run)
    }
    pub(super) fn item_requirements(&self) -> Option<script::PlayerReqState> {
        inventory::requirements::state(&self.shared.borrow(), &self.catalogs)
    }
    pub(super) fn seat_item_requirements(&self, script: &mut UiScript) {
        let (taxi, known) = {
            let s = self.shared.borrow();
            (
                s.objects
                    .active_player()
                    .and_then(|g| s.objects.object(g))
                    .is_some_and(|o| o.fields.unit_flags() & 0x0010_0000 != 0),
                s.action_state.book.spells.iter().copied().collect(),
            )
        };
        script.set_on_taxi(taxi);
        script.set_player_req_state(self.item_requirements().unwrap_or_default());
        script.set_known_spells(known);
    }
    pub(super) fn item_already_bound(&self, guid: u64) -> bool {
        let s = self.shared.borrow();
        let Some(f) = s.objects.object(guid).map(|o| &o.fields) else {
            return false;
        };
        inventory::items::already_bound(
            f,
            inventory::items::record_flags(&s.casting_items, f.object_entry().unwrap_or(0), guid),
            self.catalogs.inventory.enchants.as_ref(),
        )
    }
    pub(super) fn seat_item_record(&self, script: &mut UiScript, entry: u32) -> bool {
        let view = {
            let s = self.shared.borrow();
            record(&s, &self.catalogs, entry, true)
        };
        if let Some(view) = view {
            let view = view.resolved(benilla_ui::strings::Strings::Vm(script.lua()));
            script.set_item_template(entry, view);
            true
        } else {
            false
        }
    }
    fn ask_inventory_record(&self, entry: u32, owner: u64, callback: InventoryWait, once: bool) {
        let s = self.shared.borrow();
        if s.casting_items
            .template(entry, owner, Ask::Event(&s.commands))
            .is_none()
        {
            if once {
                s.casting_items.wait_once(entry, callback)
            } else {
                s.casting_items.wait_for(entry, callback)
            }
        }
    }
    fn defer_equip(&mut self, script: &mut UiScript, rec: PendingEquip) {
        let index = self.shared.borrow_mut().inventory.pending_equips.add(rec);
        let event = match rec {
            PendingEquip::Swap { .. } => "EQUIP_BIND_CONFIRM",
            PendingEquip::AutoEquip { .. } => "AUTOEQUIP_BIND_CONFIRM",
        };
        script.fire_event(event, vec![ScriptValue::Int(i64::from(index))]);
        script.signal_point(self);
    }
    fn replay_equip(&mut self, script: &mut UiScript, rec: PendingEquip) {
        self.seat_item_requirements(script);
        self.with_inventory_reads(script, |s| match rec {
            PendingEquip::Swap {
                src_bag,
                src_slot,
                dst_bag,
                dst_slot,
                ..
            } => {
                s.swap_items(
                    ContainerMove {
                        src_bag,
                        src_slot,
                        dst_bag,
                        dst_slot,
                        count: None,
                    },
                    true,
                );
            }
            PendingEquip::AutoEquip { bag, slot, .. } => {
                s.auto_equip_slot(bag, slot, true);
            }
        });
        script.signal_point(self);
    }
    fn release_pending_equip_end(&mut self, script: &mut UiScript, index: u32, second: bool) {
        let guid = {
            let s = self.shared.borrow();
            let rec = s.inventory.pending_equips.get(index);
            let at = |bag, slot: u32| {
                s.objects
                    .active_player()
                    .and_then(|g| s.objects.object(g))
                    .and_then(|p| {
                        inventory::slot_guid(
                            &p.fields,
                            bag,
                            u8::try_from(slot.saturating_sub(1)).unwrap_or(0),
                            &s.objects,
                        )
                    })
            };
            match (rec, second) {
                (
                    Some(PendingEquip::Swap {
                        src_bag, src_slot, ..
                    }),
                    false,
                ) => at(src_bag, src_slot),
                (
                    Some(PendingEquip::Swap {
                        dst_bag, dst_slot, ..
                    }),
                    true,
                ) => at(dst_bag, dst_slot),
                (Some(PendingEquip::AutoEquip { guid, .. }), false) => Some(guid),
                _ => None,
            }
        };
        if let Some(guid) = guid.filter(|&g| g != 0) {
            script.unlock_item(guid);
            self.inventory_sync_locks(script);
            script.signal_point(self);
        }
    }
    pub(super) fn auto_equip_item_here(
        &mut self,
        script: &mut UiScript,
        bag: i64,
        slot1: u32,
    ) -> Option<CallTail> {
        self.seat_item_requirements(script);
        let guid = {
            let s = self.shared.borrow();
            let p = &s.objects.object(s.objects.active_player()?)?.fields;
            inventory::slot_guid(
                p,
                bag,
                u8::try_from(slot1.checked_sub(1)?).ok()?,
                &s.objects,
            )?
        };
        let picked = self.with_inventory_reads(script, |s| s.put_on_cursor_for_equip(guid))?;
        script.signal_point(self);
        self.with_inventory_reads(script, |s| s.auto_equip_cursor(false, picked));
        script.signal_point(self);
        self.inventory_sync_locks(script);
        Some(Box::new(|_| {}))
    }
    pub(super) fn inventory_call(
        &mut self,
        script: &mut UiScript,
        call: &ScriptCall,
    ) -> Option<CallTail> {
        if let ScriptCall::RecordAsk(ask) = *call {
            match ask {
                RecordAsk::ItemName(entry) => {
                    let s = self.shared.borrow();
                    s.inventory.item_names.name(entry, Ask::Event(&s.commands));
                }
                RecordAsk::ItemBuildName(guid) => {
                    let s = self.shared.borrow();
                    s.names.resolve_player(guid, Ask::Event(&s.commands));
                }
                RecordAsk::AmmoItem { entry, owner } => {
                    self.ask_inventory_record(entry, owner, InventoryWait::Ammo, false)
                }
                RecordAsk::CooldownItem { entry, owner } => {
                    self.ask_inventory_record(entry, owner, InventoryWait::CooldownQuery, true)
                }
                RecordAsk::Item {
                    entry,
                    owner,
                    callback: script::ItemCallback::Tooltip,
                } => self.ask_inventory_record(entry, owner, InventoryWait::Tooltip, false),
                _ => return None,
            }
            return Some(Box::new(|_| {}));
        }
        let ScriptCall::Item(item) = call else {
            return None;
        };
        if matches!(item, ItemCall::BindOnUse { .. }) {
            return None;
        }
        let commands = self.shared.borrow().commands.clone();
        match item.clone() {
            ItemCall::Move(mv) => inventory::moves::send_container_move(&commands, mv),
            ItemCall::SwapAsk(mv) => self.defer_equip(script, PendingEquip::swap(&mv, None)),
            ItemCall::SwapWait { mv, entry } => {
                if self.seat_item_record(script, entry) {
                    if let Err(error) = self.with_inventory_reads(script, |s| s.replay_swap(mv)) {
                        log::debug!("ui_items: swap replay raised: {error}");
                    }
                    script.signal_point(self);
                } else {
                    self.shared
                        .borrow_mut()
                        .inventory
                        .pending_equips
                        .add(PendingEquip::swap(&mv, Some(entry)));
                    self.ask_inventory_record(entry, 0, InventoryWait::Swap, false);
                }
            }
            ItemCall::AutoEquipWait { entry } => {
                if self.seat_item_record(script, entry) {
                    if let Err(error) =
                        self.with_inventory_reads(script, |s| s.replay_auto_equip(entry))
                    {
                        log::debug!("ui_items: auto-equip replay raised: {error}");
                    }
                    script.signal_point(self);
                } else {
                    self.ask_inventory_record(entry, 0, InventoryWait::AutoEquip, false);
                }
            }
            ItemCall::AutoStore(a) => {
                if let (Some((src_bag, src_slot)), Some((dst_bag, _))) = (
                    inventory::wire_pos(a.src_bag, a.src_slot),
                    inventory::wire_pos(a.dst_bag, 1),
                ) {
                    let command = match a.count {
                        None => ClientCommand::AutoStoreBagItem {
                            src_bag,
                            src_slot,
                            dst_bag,
                        },
                        Some(n) => ClientCommand::SplitItem {
                            src_bag,
                            src_slot,
                            dst_bag,
                            dst_slot: 0xff,
                            count: n.min(255) as u8,
                        },
                    };
                    let _ = commands.send(command);
                }
            }
            ItemCall::Wrap {
                gift_bag,
                gift_slot,
                item_bag,
                item_slot,
            } => {
                if let (Some((gift_bag, gift_slot)), Some((item_bag, item_slot))) = (
                    inventory::wire_pos(gift_bag, gift_slot),
                    inventory::wire_pos(item_bag, item_slot),
                ) {
                    let _ = commands.send(ClientCommand::WrapItem {
                        gift_bag,
                        gift_slot,
                        item_bag,
                        item_slot,
                    });
                }
            }
            ItemCall::AutoEquip {
                bag,
                slot,
                ammo,
                picked,
            } => {
                if let Some((bag_index, wire_slot)) = inventory::wire_pos(bag, slot) {
                    inventory::moves::send_auto_equip(&commands, bag_index, wire_slot, ammo);
                    if picked {
                        let display = {
                            let s = self.shared.borrow();
                            s.objects
                                .active_player()
                                .and_then(|g| s.objects.object(g))
                                .and_then(|p| {
                                    inventory::slot_guid(
                                        &p.fields,
                                        bag,
                                        u8::try_from(slot.saturating_sub(1)).unwrap_or(0),
                                        &s.objects,
                                    )
                                })
                                .and_then(|g| s.objects.object(g))
                                .and_then(|o| o.fields.object_entry())
                                .and_then(|entry| s.casting_items.template(entry, 0, Ask::Read))
                                .map(|t| t.display_info_id)
                        };
                        if let Some(display_id) = display {
                            self.shared.borrow_mut().actions.push(HostAction::Inventory(
                                InventoryBoundary::AutoEquipSound { display_id },
                            ));
                        }
                    }
                }
            }
            ItemCall::SetAmmo { entry } => {
                let _ = commands.send(ClientCommand::SetAmmo { entry });
            }
            ItemCall::EquipAsk { bag, slot, guid } => {
                self.defer_equip(script, PendingEquip::AutoEquip { bag, slot, guid })
            }
            ItemCall::Destroy { bag, slot, count } => {
                if let Some((bag_index, slot)) = inventory::wire_pos(bag, slot) {
                    let _ = commands.send(ClientCommand::DestroyItem {
                        bag_index,
                        slot,
                        count: count.min(255) as u8,
                    });
                }
            }
            ItemCall::EquipAnswer(answer) => {
                let rec = self
                    .shared
                    .borrow()
                    .inventory
                    .pending_equips
                    .get(answer.index);
                if let Some(rec) = rec {
                    if answer.accept {
                        self.replay_equip(script, rec);
                    } else {
                        self.release_pending_equip_end(script, answer.index, false);
                        self.release_pending_equip_end(script, answer.index, true);
                    }
                    self.shared
                        .borrow_mut()
                        .inventory
                        .pending_equips
                        .take(answer.index);
                }
            }
            ItemCall::Repair { .. } | ItemCall::RepairWorn(_) => {
                self.merchant_repair_item_here(script, item.clone())
            }
            ItemCall::BindOnUse { .. } => unreachable!(),
        }
        self.inventory_sync_locks(script);
        Some(Box::new(|_| {}))
    }
    pub(super) fn inventory_record_landed(
        &mut self,
        script: &mut UiScript,
        entry: u32,
        known: bool,
    ) {
        if known {
            self.seat_item_record(script, entry);
        } else {
            script.drop_item_template(entry);
        }
    }
    pub(super) fn inventory_answer(
        &mut self,
        script: &mut UiScript,
        answer: InventoryLanded,
    ) -> bool {
        use InventoryWait as W;
        match answer.callback {
            W::SetUp(_) | W::Entry(_) => {
                let run = {
                    let mut s = self.shared.borrow_mut();
                    let SharedState {
                        inventory,
                        objects,
                        casting_items,
                        ..
                    } = &mut *s;
                    inventory.record_run(answer, objects, casting_items)
                };
                if let Some(run) = run {
                    self.deliver_inventory_notice(script, Notice::Run(run));
                }
            }
            W::Swap => {
                let parked = self
                    .shared
                    .borrow()
                    .inventory
                    .pending_equips
                    .parked_on(answer.entry);
                for (index, mv) in parked {
                    if answer.known {
                        self.seat_item_record(script, answer.entry);
                        if let Err(error) = self.with_inventory_reads(script, |s| s.replay_swap(mv))
                        {
                            log::debug!("ui_items: swap replay raised: {error}");
                        }
                        script.signal_point(self);
                    }
                    self.shared
                        .borrow_mut()
                        .inventory
                        .pending_equips
                        .take(index);
                }
            }
            W::AutoEquip => {
                if answer.known {
                    self.seat_item_record(script, answer.entry);
                    if let Err(error) =
                        self.with_inventory_reads(script, |s| s.replay_auto_equip(answer.entry))
                    {
                        log::debug!("ui_items: auto-equip replay raised: {error}");
                    }
                    script.signal_point(self);
                }
            }
            W::Ammo => {
                if answer.known {
                    script.fire_event(
                        "UNIT_INVENTORY_CHANGED",
                        vec![ScriptValue::Str("player".into())],
                    );
                    script.signal_point(self);
                }
            }
            W::Tooltip => {
                if answer.known {
                    script.answer_item_tooltips(answer.entry);
                    script.signal_point(self);
                }
            }
            W::TryOn => {
                if answer.known {
                    self.dressup_answer(script, answer.entry);
                }
                return true;
            }
            W::Trainer => self.trainer_pass(Some(script)),
            W::AuctionPage(_) | W::AuctionMessage | W::AuctionSell => {
                self.auction_item_landed(script, answer);
            }
            W::SendMail => {
                if answer.known {
                    script.fire_event("MAIL_SEND_INFO_UPDATE", vec![]);
                    script.signal_point(self);
                }
                return true;
            }
            W::Trade => {
                if answer.known {
                    script.fire_event("TRADE_UPDATE", vec![]);
                    script.signal_point(self);
                }
            }
            _ => return false,
        }
        self.inventory_sync_locks(script);
        true
    }
    fn inventory_bag_events(&mut self, script: &mut UiScript, bags: &[BagEvent]) {
        for &event in bags {
            if matches!(event, BagEvent::Raise(_)) {
                self.refresh_action_usable(script, false);
            }
            match event {
                BagEvent::Raise(Some(n)) | BagEvent::Update(n) => {
                    script.fire_event("BAG_UPDATE", vec![ScriptValue::Int(n)])
                }
                BagEvent::Closed(n) => script.fire_event("BAG_CLOSED", vec![ScriptValue::Int(n)]),
                BagEvent::Open(n) => script.fire_event("BAG_OPEN", vec![ScriptValue::Int(n)]),
                BagEvent::BankSlots => script.fire_event("PLAYERBANKSLOTS_CHANGED", vec![]),
                BagEvent::Raise(None) => continue,
            };
            script.signal_point(self);
        }
    }
    fn inventory_signals(&mut self, script: &mut UiScript, signals: Vec<watch::FieldNotice>) {
        for signal in signals {
            match signal {
                watch::FieldNotice::Player { id } => script.fire_event(
                    if id == 186 {
                        "UNIT_INVENTORY_CHANGED"
                    } else {
                        "PLAYERBANKSLOTS_CHANGED"
                    },
                    vec![ScriptValue::Str("player".into())],
                ),
                watch::FieldNotice::Signal { guid, id: _ } => {
                    script.hosted(self, |s| {
                        for token in s.unit_tokens_of(guid) {
                            s.fire_event("UNIT_INVENTORY_CHANGED", vec![ScriptValue::Str(token)]);
                        }
                    });
                }
            }
            script.signal_point(self);
        }
    }
    fn inventory_rebuild(&mut self, script: &mut UiScript) {
        self.rebuild_professions(script, true, true, false);
    }
    fn inventory_alerts(&mut self, script: &mut UiScript) {
        self.with_inventory_reads(script, UiScript::recompute_inventory_alerts);
        script.signal_point(self);
    }
    pub(super) fn deliver_inventory_notice(&mut self, script: &mut UiScript, notice: Notice) {
        match notice {
            Notice::Error(error) => {
                let key = if error.bag_family.is_some() {
                    "ERR_WRONG_BAG_TYPE_SUBCLASS"
                } else {
                    inventory::equip_error::equip_error_key(error.reason)
                };
                let mut text = script
                    .lua()
                    .globals()
                    .get::<String>(key)
                    .unwrap_or_default();
                if let Some(n) = error.required_level {
                    text = text.replace("%d", &n.to_string());
                }
                if let Some(s) = error.bag_family {
                    text = text.replace("%s", &s);
                }
                if !text.is_empty() {
                    if let Some(row) = benilla_ui::messages::by_key(key) {
                        self.shared
                            .borrow_mut()
                            .actions
                            .push(HostAction::MessageSound(row));
                    }
                    script.fire_event("UI_ERROR_MESSAGE", vec![ScriptValue::Str(text)]);
                    script.signal_point(self);
                }
                for guid in error.unlocks {
                    script.unlock_item(guid);
                    self.inventory_sync_locks(script);
                    script.signal_point(self);
                }
            }
            Notice::Run(run) => {
                let watch::Run {
                    notice,
                    signals,
                    unlocks,
                    bags,
                    alerts,
                    freed,
                    cursor,
                } = run;
                if let Some(item) = cursor {
                    if script.cursor_item().is_some_and(|c| c.guid == item) {
                        script.clear_cursor_payload();
                        script.signal_point(self);
                    }
                }
                for unlock in unlocks {
                    match unlock {
                        Unlock::Item(g) => script.unlock_item(g),
                        Unlock::Entry(guids) => script.unlock_entry_items(&guids),
                    }
                    self.inventory_sync_locks(script);
                    script.signal_point(self);
                }
                let early = notice.as_ref().is_some_and(|n| {
                    matches!(
                        n,
                        ItemNotice::Record { .. }
                            | ItemNotice::Destroyed { .. }
                            | ItemNotice::StackCount { .. }
                            | ItemNotice::Visible { .. }
                            | ItemNotice::ForeignVisible
                    )
                });
                if early {
                    self.inventory_rebuild(script);
                }
                let alerts_first = alerts
                    && notice.as_ref().is_some_and(|n| {
                        matches!(n, ItemNotice::Visible { .. } | ItemNotice::ForeignVisible)
                    });
                if alerts_first {
                    self.inventory_alerts(script);
                }
                if let Some(n) = &notice {
                    for entry in n.recounts() {
                        self.recount_action_entry(script, entry);
                    }
                    if let Some(trade) = n.trade() {
                        self.trade_touch_here(script, trade);
                    }
                }
                if let Some(ItemNotice::Entry {
                    guid,
                    new,
                    new_cached: false,
                    ..
                }) = notice.as_ref()
                {
                    self.ask_inventory_record(*new, *guid, InventoryWait::Entry(*guid), false);
                }
                match notice {
                    Some(
                        ItemNotice::Record { entry, .. } | ItemNotice::Destroyed { entry, .. },
                    ) => {
                        self.with_inventory_reads(script, |s| s.quest_item_changed(entry));
                        script.signal_point(self);
                        self.inventory_bag_events(script, &bags);
                        self.inventory_signals(script, signals);
                    }
                    Some(ItemNotice::StackCount { entry, .. }) => {
                        self.inventory_bag_events(script, &bags);
                        self.inventory_signals(script, signals);
                        self.with_inventory_reads(script, |s| s.quest_item_changed(entry));
                        script.signal_point(self);
                    }
                    Some(ItemNotice::SpellCharges { .. }) => {
                        script.fire_event("BAG_UPDATE_COOLDOWN", vec![]);
                        script.signal_point(self);
                        self.inventory_signals(script, signals);
                    }
                    Some(ItemNotice::TradeRecord { .. }) => {
                        script.fire_event("TRADE_UPDATE", vec![]);
                        script.signal_point(self);
                    }
                    Some(ItemNotice::TooltipRecord { entry }) => {
                        script.answer_item_tooltips(entry);
                        script.signal_point(self);
                    }
                    Some(ItemNotice::LockKeyRecord) => {
                        script.tooltip_object_refresh();
                        script.signal_point(self);
                    }
                    other => {
                        if matches!(other, Some(ItemNotice::Seat { .. })) {
                            self.inventory_rebuild(script);
                        }
                        self.inventory_bag_events(script, &bags);
                        if matches!(other, Some(ItemNotice::Bag { .. })) {
                            self.inventory_rebuild(script);
                        }
                        self.inventory_signals(script, signals);
                    }
                }
                if alerts && !alerts_first {
                    self.inventory_alerts(script);
                }
                match freed {
                    Freed::Nothing => {}
                    Freed::Items(guids) => {
                        for guid in guids {
                            script.forget_item_lock(guid);
                            self.shared.borrow_mut().inventory.locks.remove(&guid);
                        }
                    }
                    Freed::All => {
                        script.forget_all_item_locks();
                        self.shared.borrow_mut().inventory.locks.clear();
                    }
                }
            }
        }
        self.inventory_sync_locks(script);
    }
    pub(super) fn inventory_world_enter(&mut self, script: &mut UiScript) {
        let mut s = self.shared.borrow_mut();
        let SharedState {
            objects, inventory, ..
        } = &mut *s;
        if let Some(p) = objects.active_player().and_then(|g| objects.object(g)) {
            inventory
                .bags
                .seat(&p.fields, &|g| objects.object(g).map(|o| &o.fields));
        }
        drop(s);
        self.inventory_sync_locks(script);
    }
    /// Source UiDrain phase: copy after this frame's Lua, for the next packet's names.
    pub(super) fn inventory_copy_suffix(&self, script: &UiScript) {
        let suffix = script
            .lua()
            .globals()
            .get::<String>("ITEM_SUFFIX_TEMPLATE")
            .unwrap_or_default();
        let mut s = self.shared.borrow_mut();
        if s.inventory.suffix_template.as_deref() != Some(&suffix) {
            s.inventory.suffix_template = Some(suffix);
        }
    }
    pub(super) fn seed_inventory_vm(&mut self, script: &mut UiScript, reload: bool) {
        self.seat_item_requirements(script);
        // Source seed_vm_item_records: every held template before the first file runs.
        let ids: Vec<_> = self
            .shared
            .borrow()
            .casting_items
            .cached_template_ids()
            .collect();
        for id in ids {
            self.seat_item_record(script, id);
        }
        if let Some(enchants) = self.catalogs.inventory.enchants.as_ref() {
            script.set_enchant_names(
                enchants
                    .iter_names()
                    .map(|(id, name)| (id, name.to_owned()))
                    .collect(),
            );
            if let Some(props) = self.catalogs.inventory.random.as_ref() {
                script.set_random_properties(inventory::items::random_property_views(
                    props,
                    Some(enchants),
                ));
            }
        }
        script.set_item_req_names(
            self.catalogs
                .races
                .as_ref()
                .map_or_else(Vec::new, |t| t.visible_in_file_order())
                .into_iter()
                .map(|(id, name)| (id, name.to_owned()))
                .collect(),
            self.catalogs
                .classes
                .in_file_order()
                .into_iter()
                .map(|(id, name)| (id, name.to_owned()))
                .collect(),
        );
        let (locks, cursor) = {
            let mut s = self.shared.borrow_mut();
            if reload {
                (
                    std::mem::take(&mut s.inventory.locks),
                    Some(std::mem::take(&mut s.inventory.held_cursor)),
                )
            } else {
                (Default::default(), None)
            }
        };
        script.seed_item_locks(locks);
        if let Some(cursor) = cursor {
            script.seed_held_cursor(cursor);
        }
        if let Some(lock) = &self.catalogs.inventory.locks {
            script.set_lock_rows(inventory::lock_openers::row_views(lock));
            script.set_lock_type_names(
                self.catalogs
                    .inventory
                    .lock_types
                    .iter()
                    .flat_map(|t| t.names())
                    .map(|(id, name)| (id, name.to_owned()))
                    .collect(),
            );
        }
        self.inventory_sync_locks(script);
    }
}
