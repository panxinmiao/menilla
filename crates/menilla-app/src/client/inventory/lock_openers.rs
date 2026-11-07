//! Pinned631 lock rows and actual learned opener list.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_formats::{LockCatalog, SpellCatalog};
use benilla_ui::script::{LockOpener, LockOpeners, LockSlotView};
use std::collections::{HashMap, HashSet};
pub(crate) fn lock_openers(
    openers: &[u32],
    spells: Option<&SpellCatalog>,
    skill: &dyn Fn(u32) -> u32,
    held: HashSet<u32>,
) -> LockOpeners {
    let opening = openers.iter().filter_map(|&id| {
        let spell = spells?.get(id)?;
        Some(LockOpener {
            lock_type: spell.open_lock_type()?,
            points: spell.open_lock_skill(skill(id))?,
        })
    });
    LockOpeners {
        spells: opening.collect(),
        held,
    }
}

pub(crate) fn row_views(catalog: &LockCatalog) -> HashMap<u32, Vec<LockSlotView>> {
    catalog
        .rows()
        .map(|(id, slots)| {
            let slots = slots
                .iter()
                .map(|s| LockSlotView {
                    key_type: s.key_type,
                    index: s.index,
                    skill: s.skill,
                })
                .collect();
            (id, slots)
        })
        .collect()
}
