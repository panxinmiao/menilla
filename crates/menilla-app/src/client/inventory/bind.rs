//! Pinned631 pending equip table; never reset at world enter/leave.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_ui::script::ContainerMove;
/// One deferred action, stored as its own coordinates rather than a built packet: accept re-runs
/// the same sender with `suppress` set, so a slot that changed under the dialog is re-judged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingEquip {
    /// `EQUIP_BIND_CONFIRM`, in Lua space so the re-issue goes back through `SwapItem`, which
    /// re-derives the wire pair. `parked` is the entry a swap waits on with no question asked,
    /// its record not cached (`0x5e0dbe`), which the record's arrival replays (`0x5e1020`); an
    /// answer to its index works on it all the same (`0x5e1be0`).
    Swap {
        src_bag: i64,
        src_slot: u32,
        dst_bag: i64,
        dst_slot: u32,
        parked: Option<u32>,
    },
    /// `AUTOEQUIP_BIND_CONFIRM`, in Lua space, where the accept re-issues the pick-up and
    /// auto-equip from the slot as it stands (`0x5e1c23`). The guid is the item the cancel unlocks.
    AutoEquip { bag: i64, slot: u32, guid: u64 },
}

impl PendingEquip {
    /// A swap's record from its move, parked on `parked` or asked.
    pub(crate) fn swap(mv: &ContainerMove, parked: Option<u32>) -> Self {
        PendingEquip::Swap {
            src_bag: mv.src_bag,
            src_slot: mv.src_slot,
            dst_bag: mv.dst_bag,
            dst_slot: mv.dst_slot,
            parked,
        }
    }
}

/// The client's pending-equip array (`0xc4c290`-`0xc4c29c`, stride `0x20`), allocated by
/// `0x5e1110`: the event's `arg1` is a 0-based index into it, passed through Lua untouched.
/// Not reset on world enter or leave: the reference zeroes it once at static init.
#[derive(Default)]
pub(crate) struct PendingEquips {
    slots: Vec<Option<PendingEquip>>,
}

impl PendingEquips {
    /// Files into the first free index, growing only when none is free, as the reference does.
    pub(crate) fn add(&mut self, rec: PendingEquip) -> u32 {
        let idx = match self.slots.iter().position(Option::is_none) {
            Some(i) => {
                self.slots[i] = Some(rec);
                i
            }
            None => {
                self.slots.push(Some(rec));
                self.slots.len() - 1
            }
        };
        u32::try_from(idx).unwrap_or(u32::MAX)
    }

    /// The element as the table holds it now; `None` for an index nobody filed or one freed.
    pub(crate) fn get(&self, index: u32) -> Option<PendingEquip> {
        self.slots.get(index as usize).copied().flatten()
    }

    /// Frees the element. An index nobody filed does nothing, as `0x5e1be0` bounds-checks it.
    pub(crate) fn take(&mut self, index: u32) -> Option<PendingEquip> {
        self.slots.get_mut(index as usize)?.take()
    }

    /// Live records: a cancelled or accepted question must free its element.
    #[cfg(test)]
    pub(crate) fn live(&self) -> usize {
        self.slots.iter().flatten().count()
    }

    /// The swaps parked on `entry`, by index, in the table's order (`0x5e1087`-`0x5e10ed`).
    /// `0x5e1020` matches on the element's entry field `+0x18`, which a question's record holds
    /// too (`0x5e0ee0`, beside the parked one's `0x5e0e1f`), so it replays and frees a standing
    /// question on that entry as well; this walk takes the parked records alone, and a standing
    /// question keeps its record for its dialog.
    pub(crate) fn parked_on(&self, entry: u32) -> Vec<(u32, ContainerMove)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, rec)| match *rec {
                Some(PendingEquip::Swap {
                    src_bag,
                    src_slot,
                    dst_bag,
                    dst_slot,
                    parked: Some(e),
                }) if e == entry => Some((
                    u32::try_from(i).ok()?,
                    ContainerMove {
                        src_bag,
                        src_slot,
                        dst_bag,
                        dst_slot,
                        count: None,
                    },
                )),
                _ => None,
            })
            .collect()
    }
}
