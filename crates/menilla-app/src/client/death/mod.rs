//! Pinned631 death/dialog stores over the canonical session and original Lua host.
//! The server owns health, ghost state, inventory and resurrection outcomes.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
mod host;
mod net;
mod watch;

use super::{ClientCatalogs, host::SharedState, query_cache::Ask};
use benilla_protocol::ObjectFields;
use benilla_ui::script::{DeathUiState, ScriptValue, UiScript};
use menilla_session::world::{ObjectBody, ObjectRecord};
use std::time::Instant;

const CORPSE_RANGE_SQ: f32 = 40.0 * 40.0;
const HEALER_RANGE_SQ: f32 = 5.5556 * 5.5556;
const AREA_AURA: u32 = 2584;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct CorpsePoint {
    display_map: i32,
    position: [f32; 3],
    corpse_map: u32,
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ResurrectOffer {
    caster: u64,
    name: String,
    sickness: bool,
    has_timer: bool,
    waits_name: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum ReleaseTimer {
    #[default]
    Unset,
    At(f64),
    Off,
}
#[derive(Default)]
pub(super) struct DeathState {
    release: ReleaseTimer,
    reclaim_at: Option<f64>,
    corpse: Option<CorpsePoint>,
    resurrect: Option<ResurrectOffer>,
    corpse_guid: Option<u64>,
    spirit_healer: Option<u64>,
    water_walk: bool,
    corpse_in_range: bool,
    area: AreaSpiritHealer,
    // NetStatus and CurrentMap facts supplied at their actual session/world cuts.
    connected: bool,
    map: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Notice {
    Signal(&'static str),
    Resurrect(String),
    Skinned(bool),
    XpLoss(i64),
    Ghost(bool),
    GhostEdge(bool),
    Aura(super::aura_host::AuraHostAction),
}
impl Notice {
    fn fire(self, script: &mut UiScript) {
        match self {
            Self::Signal(event) => script.fire_event(event, vec![]),
            Self::Resurrect(name) => {
                script.fire_event("RESURRECT_REQUEST", vec![ScriptValue::Str(name)])
            }
            Self::Skinned(free_repop) => {
                script.fire_event("PLAYER_SKINNED", vec![ScriptValue::Int(i64::from(free_repop))])
            }
            Self::XpLoss(cost) => {
                script.fire_event("CONFIRM_XP_LOSS", vec![ScriptValue::Int(cost)])
            }
            Self::Ghost(_) | Self::GhostEdge(_) | Self::Aura(_) => {
                unreachable!("notice has synchronous host legs")
            }
        }
    }
}
impl DeathState {
    pub(super) fn map_point(&self) -> Option<benilla_ui::script::UnitMapPosition> {
        let corpse = self.corpse.as_ref()?;
        Some(benilla_ui::script::UnitMapPosition {
            map: u32::try_from(corpse.display_map).ok()?,
            x: corpse.position[0],
            y: corpse.position[1],
        })
    }
    pub(super) fn free_store_callbacks(&mut self) {
        if let Some(offer) = &mut self.resurrect {
            offer.waits_name = false;
        }
    }
    fn reset_corpse(&mut self) -> Option<Notice> {
        self.corpse = None;
        std::mem::take(&mut self.corpse_in_range).then_some(Notice::Signal("CORPSE_OUT_OF_RANGE"))
    }
    fn corpse_signal(&self) -> Notice {
        Notice::Signal(
            if self
                .corpse
                .as_ref()
                .is_some_and(|p| p.display_map as i64 != i64::from(p.corpse_map))
            {
                "CORPSE_IN_INSTANCE"
            } else {
                "CORPSE_IN_RANGE"
            },
        )
    }
}
fn now(s: &SharedState) -> f64 {
    s.ui_clock.borrow().frame().elapsed.as_secs_f64()
}
fn player(s: &SharedState) -> Option<&ObjectRecord> {
    s.death.connected.then_some(())?;
    held_player(s)
}
fn held_player(s: &SharedState) -> Option<&ObjectRecord> {
    s.objects.active_player().and_then(|g| s.objects.object(g))
}
fn position(record: &ObjectRecord) -> Option<[f32; 3]> {
    record.pose().map(|pose| pose.position)
}
fn distance_squared(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}
fn healer_in_range(s: &SharedState, healer: u64) -> bool {
    held_player(s)
        .and_then(position)
        .zip(s.objects.object(healer).and_then(position))
        .is_some_and(|(a, b)| distance_squared(a, b) <= HEALER_RANGE_SQ)
}

#[derive(Clone, Debug, PartialEq)]
enum SelfRes {
    Spell {
        label: String,
    },
    Item {
        bag: u8,
        slot: u8,
        guid: u64,
        entry: u32,
        label: String,
    },
}
impl SelfRes {
    fn label(&self) -> &str {
        match self {
            Self::Spell { label } | Self::Item { label, .. } => label,
        }
    }
}
// The action intentionally has no health test; HasSoulstone's dead gate is in state().
fn self_res(s: &SharedState, c: &ClientCatalogs, fields: &ObjectFields) -> Option<SelfRes> {
    if let Some(id) = fields.player_self_res_spell() {
        let label = c
            .spells
            .as_ref()
            .and_then(|c| c.catalog.get(id))
            .map_or_else(|| "UNKNOWN".into(), |d| d.name.clone());
        return Some(SelfRes::Spell { label });
    }
    super::casting_inventory::walk::collect_inventory(fields, &s.objects)
        .into_iter()
        .find_map(|(bag, slot, guid)| {
            let entry = s.objects.object(guid)?.fields.object_entry()?;
            let item = s.casting_items.template(entry, guid, Ask::Read)?;
            item.spells
                .iter()
                .any(|sp| {
                    sp.trigger == 0
                        && c.spells
                            .as_ref()
                            .and_then(|c| c.catalog.get(sp.spell_id))
                            .is_some_and(|d| d.effects.contains(&94))
                })
                .then(|| SelfRes::Item {
                    bag,
                    slot,
                    guid,
                    entry,
                    label: item.name.clone(),
                })
        })
}
fn state(s: &SharedState, c: &ClientCatalogs) -> DeathUiState {
    let death = &s.death;
    let time = now(s);
    DeathUiState {
        release_remaining: match death.release {
            ReleaseTimer::Unset => Some(0.),
            ReleaseTimer::At(at) => Some((at - time).max(0.) as f32),
            ReleaseTimer::Off => None,
        },
        recovery_delay: death.reclaim_at.map_or(0., |at| (at - time).max(0.) as f32),
        resurrect_sickness: death.resurrect.as_ref().is_some_and(|o| o.sickness),
        resurrect_has_timer: death.resurrect.as_ref().is_some_and(|o| o.has_timer),
        spirit_healer_in_range: player(s).is_some()
            && death.spirit_healer.is_some_and(|g| healer_in_range(s, g)),
        sickness_duration: None,
        self_res_label: player(s)
            .filter(|p| p.fields.unit_is_dead())
            .and_then(|p| self_res(s, c, &p.fields))
            .map(|r| r.label().to_owned()),
    }
}

#[derive(Default)]
struct AreaSpiritHealer {
    healer: Option<u64>,
    deadline: Option<Instant>,
}
#[derive(Default, Debug, PartialEq, Eq)]
struct HealerChange {
    cancel: bool,
    query: Option<u64>,
}
impl AreaSpiritHealer {
    fn set(&mut self, healer: Option<u64>) -> HealerChange {
        let healer = healer.filter(|g| *g != 0);
        if self.healer == healer {
            return HealerChange::default();
        }
        self.healer = healer;
        HealerChange {
            cancel: self.deadline.take().is_some(),
            query: healer,
        }
    }
    fn on_time(&mut self, healer: u64, ms: u32, at: Instant) -> bool {
        if self.healer != Some(healer) || ms as i32 <= 0 {
            return false;
        }
        self.deadline = Some(at + std::time::Duration::from_millis(u64::from(ms)));
        true
    }
    fn seconds(&self, at: Instant) -> u32 {
        self.deadline.map_or(0, |d| {
            u32::try_from(d.saturating_duration_since(at).as_secs()).unwrap_or(u32::MAX)
        })
    }
}
fn scan_spirit(s: &mut SharedState, c: &ClientCatalogs) -> Vec<HealerChange> {
    let Some(here) = held_player(s)
        .filter(|p| p.fields.player_is_ghost())
        .and_then(position)
    else {
        return vec![s.death.area.set(None)];
    };
    let mut out = Vec::new();
    if let Some(guid) = s.death.area.healer {
        if !s
            .objects
            .object(guid)
            .and_then(position)
            .is_some_and(|p| distance_squared(p, here) <= 22. * 22.)
        {
            out.push(s.death.area.set(None));
        }
    }
    if s.death.area.healer.is_some() {
        return out;
    }
    let adopted = {
        let rel = s.relations(c);
        let Some(me) = rel.me() else {
            return out;
        };
        // The callback never stops: the greatest unique listed stamp is the
        // source walk's last eligible unit. No allocation or sort is needed.
        s.objects
            .objects()
            .filter(|(_, r)| {
                matches!(
                    r.body,
                    ObjectBody::World {
                        kind: benilla_protocol::EntityKind::Unit,
                        ..
                    }
                )
            })
            .filter(|(_, r)| r.fields.unit_npc_flags() & (1 << 6) != 0)
            .filter(|(_, r)| position(r).is_some_and(|p| distance_squared(p, here) <= 20. * 20.))
            .filter(|(g, r)| rel.get().can_assist(&rel.unit_of(*g, &r.fields), &me))
            .max_by_key(|(_, r)| r.listed)
            .map(|(g, _)| g)
    };
    if let Some(guid) = adopted {
        out.push(s.death.area.set(Some(guid)));
    }
    out
}

#[cfg(test)]
mod tests;
