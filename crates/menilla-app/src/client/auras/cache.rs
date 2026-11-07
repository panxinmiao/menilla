//! Pinned631 ui_aura derivation over canonical descriptors.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::live::{shown_in_aura_ui, tracking_state_of, until_cancelled};
use benilla_formats::SpellCatalog;
use benilla_protocol::{
    messages::{UnitAuraSlot, AURA_FLAG_CANCELABLE, UNIT_AURA_POSITIVE_SLOTS},
    ObjectFields,
};
use benilla_ui::script::{AuraState, TrackingState, UiScript};
use menilla_session::world::ObjectWorld;
const SPELL_ATTR_EX_IS_CHANNELED: u32 = 0x4;
/// A record of the player's cache (`0xbc6040`), made by `BuildBuffRecord 0x4e44b0` when its aura
/// enters: the position persists, and only the stack count refreshes.
struct CachedAura {
    slot: u8,
    spell_id: u32,
    /// The `AURAFLAGS` nibble and the `AURALEVELS` byte as the record was made (`+0xa`, `+0x8`).
    flags: u8,
    level: u8,
    stacks: u8,
}

/// The player's aura cache: buffs and debuffs interleaved, in insertion order.
#[derive(Default)]
pub(crate) struct PlayerAuraCache {
    auras: Vec<CachedAura>,
}

fn reconcile(cache: &mut Vec<CachedAura>, live: &[UnitAuraSlot], _now: f64) {
    cache.retain(|c| {
        live.iter()
            .any(|a| a.slot == c.slot && a.spell_id == c.spell_id)
    });
    for a in live {
        if let Some(c) = cache.iter_mut().find(|c| c.slot == a.slot) {
            c.stacks = a.stacks;
        } else {
            cache.push(CachedAura {
                slot: a.slot,
                spell_id: a.spell_id,
                flags: a.flags,
                level: a.level,
                stacks: a.stacks,
            });
        }
    }
}

fn rebuild(
    cache: &mut Vec<CachedAura>,
    store: &ObjectFields,
    catalog: Option<&SpellCatalog>,
    now: f64,
) -> Option<TrackingState> {
    let occupied: Vec<UnitAuraSlot> = store.unit_auras().collect();
    // Filtered before the cache, so a hidden aura takes no position (`0x4e42b6`-`0x4e4308`).
    let live: Vec<UnitAuraSlot> = occupied
        .iter()
        .filter(|a| shown_in_aura_ui(catalog, a.spell_id))
        .copied()
        .collect();
    reconcile(cache, &live, now);
    tracking_state_of(catalog, &occupied)
}

/// The cache as `GetPlayerBuff` and its family read it. It carries no duration: the timers read
/// the expiry array through the lent host ([`AuraLive`]), as the reference's reader does at the
/// call (`0x4e4450`).
fn player_list(
    cache: &[CachedAura],
    catalog: Option<&SpellCatalog>,
    spell_durations: Option<&benilla_formats::SpellDurationCatalog>,
) -> Vec<AuraState> {
    cache
        .iter()
        .map(|c| {
            let display = catalog.and_then(|cat| cat.get(c.spell_id));
            let flag = until_cancelled(
                display,
                display.and_then(|d| spell_durations.and_then(|c| c.get(d.duration_index))),
                c.flags & AURA_FLAG_CANCELABLE != 0,
            );
            AuraState {
                spell_id: c.spell_id,
                slot: c.slot,
                name: display.map(|d| d.name.clone()),
                icon: display.and_then(|d| d.icon.clone()),
                count: c.stacks,
                level: c.level,
                debuff_type: display
                    .zip(catalog)
                    .and_then(|(d, cat)| cat.dispel_name(d))
                    .map(str::to_string),
                duration: 0.0,
                expiration_time: 0.0,
                helpful: c.slot < UNIT_AURA_POSITIVE_SLOTS,
                cancelable: c.flags & AURA_FLAG_CANCELABLE != 0,
                until_cancelled: flag.unwrap_or(false),
                until_cancelled_unknown: flag.is_none(),
                channeled: display
                    .is_some_and(|d| d.attributes_ex & SPELL_ATTR_EX_IS_CHANNELED != 0),
                // No reader of the buff cache takes a `raidFilter`, nor runs the vision test
                // (`0x4e4170`).
                raid_listed: false,
                vision_hidden: false,
            }
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlayerAuraSnapshot {
    pub auras: Vec<AuraState>,
    pub tracking: Option<TrackingState>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Publish {
    Entry,
    Watch,
}
impl PlayerAuraSnapshot {
    /// Entry and watch intentionally retain their distinct source setter order.
    pub(crate) fn publish(self, script: &mut UiScript, why: Publish) {
        match why {
            Publish::Entry => {
                script.set_tracking(self.tracking);
                script.set_player_auras(self.auras);
            }
            Publish::Watch => {
                script.set_player_auras(self.auras);
                script.set_tracking(self.tracking);
            }
        }
        script.fire_event("PLAYER_AURAS_CHANGED", vec![]);
    }
}
impl PlayerAuraCache {
    pub(crate) fn enter_world(
        &mut self,
        objects: &ObjectWorld,
        spells: Option<&crate::client::actions::Spells>,
        now: f64,
    ) -> Option<PlayerAuraSnapshot> {
        let store = &objects.object(objects.active_player()?)?.fields;
        Some(self.rebuild(store, spells, now))
    }
    pub(crate) fn rebuild(
        &mut self,
        store: &ObjectFields,
        spells: Option<&crate::client::actions::Spells>,
        now: f64,
    ) -> PlayerAuraSnapshot {
        let catalog = spells.map(|s| &s.catalog);
        let tracking = rebuild(&mut self.auras, store, catalog, now);
        PlayerAuraSnapshot {
            auras: player_list(&self.auras, catalog, spells.map(|s| &s.durations)),
            tracking,
        }
    }
    pub(crate) fn clear(&mut self) {
        self.auras.clear();
    }
}
