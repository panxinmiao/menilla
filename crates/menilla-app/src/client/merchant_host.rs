//! Pinned631 synchronous ordinary merchant calls and packet-place window/callback delivery.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{
    casting_inventory::{InventoryLanded, InventoryWait},
    host::{self, SharedState},
    inventory,
    merchant::{self, calls::Step, live::MerchantReads, Notice},
    query_cache::Ask,
    ClientCatalogs, ClientHost, HostAction,
};
use benilla_ui::script::{
    live::LiveAsk, CallTail, CursorPayload, ItemCall, ItemCallback, MerchantCall, RecordAsk,
    ScriptCall, UiScript, EQUIPMENT_BAG,
};
use menilla_session::ClientCommand;
#[derive(Clone, Debug)]
pub enum MerchantBoundary {
    /// The source quest-log item-bought walk, before the window stock signal. Its owner must
    /// read the actual log/quest records; no synthetic quest progress is composed here.
    Bought { entry: u32, count: u32 },
}
fn reads<'a>(s: &'a SharedState, c: &'a ClientCatalogs) -> MerchantReads<'a> {
    MerchantReads {
        open: &s.merchant,
        objects: &s.objects,
        items: &s.casting_items,
        icons: c.item_displays.as_ref(),
        tables: &c.merchant,
        rolls: inventory::items::RollCatalogs {
            props: c.inventory.random.as_ref(),
            enchants: c.inventory.enchants.as_ref(),
            suffix_template: s.inventory.suffix_template.as_deref(),
        },
        relations: s.relations(c),
    }
}
impl ClientHost {
    pub(super) fn merchant_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        reads(&self.shared.borrow(), &self.catalogs).answer(ask)
    }
    /// Source 0x4909b0: silent reset at the cascade's merchant leg; a later packet's write
    /// may already have settled the owed reset, in which case its newer cell/rows survive.
    pub(super) fn merchant_world_enter(&mut self, script: &mut UiScript) {
        self.shared.borrow_mut().merchant.settle_world_reset();
        script.set_merchant(None);
    }
    /// Source close core. It is fully synchronous: the caller resumes only after both the
    /// close event and cursor/repair-mode tail listeners have run. No deferred tail remains.
    pub(super) fn merchant_close_here(&mut self, script: &mut UiScript) {
        let vendor = self.shared.borrow().merchant.vendor;
        let Some(vendor) = vendor else {
            return;
        };
        if self.release_interaction_here(script, vendor, true) {
            self.merchant_close_here(script);
        }
        self.shared.borrow_mut().merchant.clear();
        script.fire_event("MERCHANT_CLOSED", vec![]);
        script.signal_point(self);
        if matches!(
            script.held_cursor().payload(),
            Some(CursorPayload::Merchant(_))
        ) {
            script.clear_cursor_payload();
        }
        script.end_repair_mode();
        script.signal_point(self);
        self.inventory_sync_locks(script);
    }
    /// The same engine close while no VM is installed. Source `close_tail` is inside
    /// `ui_session::fire` and has no no-VM work: keep held cursor/repair state and record
    /// callbacks untouched, while the actual latch/cell still release and clear.
    pub(super) fn merchant_close_without_vm(&mut self) {
        let vendor = self.shared.borrow().merchant.vendor;
        let Some(vendor) = vendor else {
            return;
        };
        if self.release_interaction_without_vm(vendor, true) {
            self.merchant_close_without_vm();
        }
        self.shared.borrow_mut().merchant.clear();
    }
    pub(super) fn merchant_open_here(
        &mut self,
        script: &mut UiScript,
        vendor: u64,
        items: Vec<benilla_protocol::messages::VendorItem>,
    ) {
        {
            let s = self.shared.borrow();
            if s.merchant.vendor.is_some() && !s.merchant.items.is_empty() {
                s.casting_items.cancel_waits(InventoryWait::Merchant);
            }
        }
        host::trigger_tutorial(script, &self.shared, super::tutorial::id::VENDORS);
        script.signal_point(self);
        self.register_interaction_here(script, vendor);
        self.shared.borrow_mut().merchant.open(vendor, items);
        script.fire_event("MERCHANT_SHOW", vec![]);
        script.signal_point(self);
    }
    pub(super) fn merchant_open_without_vm(
        &mut self,
        vendor: u64,
        items: Vec<benilla_protocol::messages::VendorItem>,
    ) {
        {
            let s = self.shared.borrow();
            if s.merchant.vendor.is_some() && !s.merchant.items.is_empty() {
                s.casting_items.cancel_waits(InventoryWait::Merchant);
            }
        }
        let _ = self
            .shared
            .borrow_mut()
            .tutorials
            .fire_now(super::tutorial::id::VENDORS);
        self.register_interaction_without_vm(vendor);
        self.shared.borrow_mut().merchant.open(vendor, items);
    }
    /// The container right-click's sale arm requires an open vendor; PickupMerchantItem's
    /// distinct MerchantCall::Sell is deliberately allowed to send vendor0 by its source.
    pub(super) fn merchant_sell_here(&mut self, _script: &mut UiScript, guid: u64, count: u8) {
        let s = self.shared.borrow();
        if let Some(vendor) = s.merchant.vendor {
            let _ = s.commands.send(ClientCommand::SellItem {
                vendor,
                item_guid: guid,
                count,
            });
        }
    }
    pub(super) fn merchant_repair_item_here(&mut self, script: &mut UiScript, call: ItemCall) {
        let facts = {
            let s = self.shared.borrow();
            let r = reads(&s, &self.catalogs);
            let (Some(vendor), Some((_, me))) = (s.merchant.vendor, r.player()) else {
                return;
            };
            let guid = match call {
                ItemCall::Repair { bag, slot } => u8::try_from(slot.saturating_sub(1))
                    .ok()
                    .and_then(|i| inventory::slot_guid(me, bag, i, &s.objects)),
                ItemCall::RepairWorn(id) => (1..=19)
                    .contains(&id)
                    .then(|| u8::try_from(id - 1).ok())
                    .flatten()
                    .and_then(|i| inventory::slot_guid(me, EQUIPMENT_BAG, i, &s.objects)),
                _ => None,
            };
            let Some(guid) = guid else {
                return;
            };
            (vendor, guid, r.repair_refuses([guid]))
        };
        if facts.2 {
            host::display_key(script, &self.shared, "ERR_NOT_ENOUGH_MONEY");
            script.signal_point(self);
            return;
        }
        script.queue_sound_kit("ITEM_REPAIR");
        let _ = self
            .shared
            .borrow()
            .commands
            .send(ClientCommand::RepairItem {
                vendor: facts.0,
                item_guid: facts.1,
            });
    }
    pub(super) fn merchant_call(
        &mut self,
        script: &mut UiScript,
        call: &ScriptCall,
    ) -> Option<CallTail> {
        if let ScriptCall::RecordAsk(RecordAsk::Item {
            entry,
            owner,
            callback,
        }) = *call
        {
            if matches!(callback, ItemCallback::Merchant | ItemCallback::Buyback) {
                let mut s = self.shared.borrow_mut();
                let owner = if callback == ItemCallback::Merchant {
                    s.merchant.vendor.unwrap_or(0)
                } else {
                    owner
                };
                if s.casting_items
                    .template(entry, owner, Ask::Event(&s.commands))
                    .is_none()
                {
                    s.casting_items.wait_for(
                        entry,
                        if callback == ItemCallback::Merchant {
                            InventoryWait::Merchant
                        } else {
                            InventoryWait::Buyback
                        },
                    );
                    if callback == ItemCallback::Merchant {
                        s.merchant.pending += 1;
                    }
                }
                return Some(Box::new(|_| {}));
            }
        }
        let ScriptCall::Merchant(call) = call else {
            return None;
        };
        if *call == MerchantCall::Close {
            self.merchant_close_here(script);
            return Some(Box::new(|_| {}));
        }
        let step = {
            let s = self.shared.borrow();
            let r = reads(&s, &self.catalogs);
            merchant::calls::step(&s.merchant, r.player(), *call)
        };
        match step {
            Step::None => {}
            Step::Send(command) => {
                let _ = self.shared.borrow().commands.send(command);
            }
            Step::RepairAll => {
                let result = {
                    let s = self.shared.borrow();
                    let r = reads(&s, &self.catalogs);
                    let (Some(vendor), Some((_, p))) = (s.merchant.vendor, r.player()) else {
                        return Some(Box::new(|_| {}));
                    };
                    (
                        vendor,
                        r.repair_refuses((0..19u8).filter_map(|i| p.player_inv_slot(i))),
                    )
                };
                if result.1 {
                    host::display_key(script, &self.shared, "ERR_NOT_ENOUGH_MONEY");
                    script.signal_point(self);
                } else {
                    let _ = self
                        .shared
                        .borrow()
                        .commands
                        .send(ClientCommand::RepairItem {
                            vendor: result.0,
                            item_guid: 0,
                        });
                }
            }
        }
        Some(Box::new(|_| {}))
    }
    pub(super) fn merchant_record_without_vm(&mut self, answer: InventoryLanded) -> bool {
        match answer.callback {
            InventoryWait::Merchant => {
                self.shared.borrow_mut().merchant.row_answered();
                true
            }
            InventoryWait::Buyback => true,
            _ => false,
        }
    }
    /// Both record and refusal callbacks run; pending is window-owned, never entry-owned.
    pub(super) fn merchant_answer(
        &mut self,
        script: &mut UiScript,
        answer: InventoryLanded,
    ) -> bool {
        let update = match answer.callback {
            InventoryWait::Merchant => self.shared.borrow_mut().merchant.row_answered(),
            InventoryWait::Buyback => true,
            _ => return false,
        };
        if update {
            script.fire_event("MERCHANT_UPDATE", vec![]);
            script.signal_point(self);
        }
        true
    }
    pub(super) fn deliver_merchant_notice(&mut self, script: &mut UiScript, notice: Notice) {
        match notice {
            Notice::Open { vendor, items } => self.merchant_open_here(script, vendor, items),
            Notice::Show => {
                script.fire_event("MERCHANT_SHOW", vec![]);
                script.signal_point(self);
            }
            Notice::Update => {
                script.fire_event("MERCHANT_UPDATE", vec![]);
                script.signal_point(self);
            }
            Notice::Line(key) => {
                host::display_key(script, &self.shared, key);
                script.signal_point(self);
            }
            Notice::Unlock(guid) => {
                script.unlock_item(guid);
                self.inventory_sync_locks(script);
                script.signal_point(self);
            }
            Notice::Bought { entry, count } => self.shared.borrow_mut().actions.push(
                HostAction::Merchant(MerchantBoundary::Bought { entry, count }),
            ),
        }
    }
}
