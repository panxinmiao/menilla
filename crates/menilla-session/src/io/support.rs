//! Small source IO seams independent of the renderer and application caches.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use std::sync::{Mutex, MutexGuard};

pub(super) trait LockRecover<T> {
    fn lock_recover(&self) -> MutexGuard<'_, T>;
}

impl<T> LockRecover<T> for Mutex<T> {
    fn lock_recover(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The eight source WDB stores whose encoded answers precede decoded records.
pub(super) fn is_saved_answer(opcode: u16) -> bool {
    use benilla_protocol::messages::opcode as op;
    matches!(
        opcode,
        op::SMSG_CREATURE_QUERY_RESPONSE
            | op::SMSG_GAMEOBJECT_QUERY_RESPONSE
            | op::SMSG_ITEM_NAME_QUERY_RESPONSE
            | op::SMSG_ITEM_QUERY_SINGLE_RESPONSE
            | op::SMSG_NPC_TEXT_UPDATE
            | op::SMSG_QUEST_QUERY_RESPONSE
            | op::SMSG_PAGE_TEXT_QUERY_RESPONSE
            | op::SMSG_ITEM_TEXT_QUERY_RESPONSE
    )
}

/// Source network threads run at Darwin's UserInitiated QoS (0x19).
pub(super) fn promote_network_thread() {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
        }
        let rc = unsafe { pthread_set_qos_class_self_np(0x19, 0) };
        if rc != 0 {
            static WARNED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                log::warn!("network thread QoS promotion to UserInitiated failed (rc={rc})");
            }
        }
    }
}
