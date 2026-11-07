//! Pinned631 `items::RefusalWalk`, with native synchronous callback signals.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! The native packet lane drains each callback's Lua listeners inline. Consequently the source
//! deferred `done`/mark/tail bridge is unnecessary: every registration occurs while this walk's
//! current link is active. Its current-last test is still captured before running the callback.
use super::{CastingInventory, InventoryWait};
pub(super) struct RefusalWalk {
    pub(super) entry: u32,
    list: Vec<InventoryWait>,
    next: usize,
    last: bool,
}
impl CastingInventory {
    pub(crate) fn begin_refusal_walk(&self, entry: u32, list: Vec<InventoryWait>) {
        let mut walk = self.refusal.lock().unwrap_or_else(|e| e.into_inner());
        debug_assert!(walk.is_none(), "source item answer walks cannot overlap");
        *walk = Some(RefusalWalk {
            entry,
            list,
            next: 0,
            last: false,
        });
    }
    pub(crate) fn next_refusal_step(&self) -> Option<InventoryWait> {
        let mut active = self.refusal.lock().unwrap_or_else(|e| e.into_inner());
        let walk = active.as_mut()?;
        let callback = *walk.list.get(walk.next)?;
        walk.next += 1;
        walk.last = walk.next == walk.list.len();
        Some(callback)
    }
    pub(crate) fn end_refusal_walk(&self) {
        self.refusal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
    pub(super) fn in_refusal_walk(&self, entry: u32) -> bool {
        self.refusal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|w| w.entry == entry)
    }
    pub(super) fn walk_takes(&self, entry: u32, callback: InventoryWait, once: bool) -> bool {
        let mut active = self.refusal.lock().unwrap_or_else(|e| e.into_inner());
        let Some(walk) = active.as_mut().filter(|w| w.entry == entry) else {
            return false;
        };
        if !walk.last && !(once && walk.list.contains(&callback)) {
            walk.list.push(callback);
        }
        true
    }
}
