//! Pinned631 quest_markers/query: canonical descriptors decide the actual asks.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{gameobjects::npc::QuestStatuses, relations::LiveRelations};
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
use menilla_session::{
    world::{ObjectBody, ObjectNotice, ObjectWorld},
    ClientCommand,
};
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod tests;

#[derive(Debug)]
pub(crate) enum QueryEffect {
    Send(ClientCommand),
    ClearFlightMaster { guid: u64 },
}

#[derive(Clone, Copy)]
struct AskKey {
    allocation: u64,
    key: Option<u64>,
}

struct FlightMasterStatus {
    allocation: u64,
    known: bool,
}

/// Per-allocation ask and flight-master status from the actual packet owners.
/// ObjectFields and quest statuses remain in their existing canonical owners.
#[derive(Default)]
pub(crate) struct Queries {
    me: Option<(u64, u64)>,
    generation: u64,
    was_dead: bool,
    my_faction: Option<u32>,
    asks: HashMap<u64, AskKey>,
    changed: HashSet<u64>,
    flight_masters: HashMap<u64, FlightMasterStatus>,
}

impl Queries {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Source Ref<ObjectStore>::is_changed, from the actual ingress notices.
    /// Call for every ObjectNotice, including unchanged multiword visits.
    pub(crate) fn notice(&mut self, notice: &ObjectNotice) {
        match notice {
            ObjectNotice::Field { guid, .. }
            | ObjectNotice::FieldVisit { guid, .. }
            | ObjectNotice::CreateHook(guid)
            | ObjectNotice::DisplayWatch(guid)
            | ObjectNotice::ReactivatedEnd(guid) => {
                self.changed.insert(*guid);
            }
            ObjectNotice::Allocated(guid) => {
                self.asks.remove(guid);
                self.clear_flight_master(*guid);
                self.changed.insert(*guid);
            }
            ObjectNotice::Destroyed(guid) => {
                self.asks.remove(guid);
                self.clear_flight_master(*guid);
                self.changed.remove(guid);
            }
            _ => {}
        }
    }

    pub(crate) fn flight_status_event(
        &mut self,
        objects: &ObjectWorld,
        event: &SessionEvent,
    ) -> bool {
        let SessionEvent::TaxiNodeStatus { guid, known } = *event else {
            return false;
        };
        // The source answer belongs to the live flight-master entity, never a
        // future object with the same GUID or another kind of actor.
        if let Some(record) = objects.object(guid).filter(|record| {
            matches!(
                record.body,
                ObjectBody::World {
                    kind: EntityKind::Unit,
                    ..
                }
            ) && record.fields.unit_npc_flags() & 0x8 != 0
        }) {
            self.flight_masters.insert(
                guid,
                FlightMasterStatus {
                    allocation: record.allocation,
                    known,
                },
            );
        }
        true
    }

    pub(crate) fn clear_flight_master(&mut self, guid: u64) {
        self.flight_masters.remove(&guid);
    }

    /// Update after packet ingress and the VM pass. Epochs come from the actual
    /// QuestGiver/LatchRefreshes owners; relation changes are the source catalog
    /// and reputation change detection, not an independent reaction cache.
    pub(crate) fn update(
        &mut self,
        objects: &ObjectWorld,
        relations: &LiveRelations<'_>,
        quest: &mut QuestStatuses,
        reask_epoch: u32,
        latch_refresh_epoch: u32,
        relations_changed: bool,
    ) -> Vec<QueryEffect> {
        quest.retain_statuses(|guid| objects.object(guid).is_some());
        self.flight_masters.retain(|guid, status| {
            objects
                .object(*guid)
                .or_else(|| objects.released(*guid))
                .is_some_and(|record| record.allocation == status.allocation)
        });
        self.asks.retain(|guid, old| {
            objects
                .object(*guid)
                .or_else(|| objects.released(*guid))
                .is_some_and(|record| record.allocation == old.allocation)
        });
        let Some(me) = objects.active_player() else {
            self.changed.clear();
            return Vec::new();
        };
        let Some(record) = objects.object(me) else {
            return Vec::new();
        };
        if self.me != Some((me, record.allocation)) {
            self.me = Some((me, record.allocation));
            self.generation = 0;
            self.was_dead = false;
            self.my_faction = None;
        }
        let store = &record.fields;
        let reasks = reask_epoch.wrapping_add(latch_refresh_epoch);
        let generation = self_generation(store) ^ (u64::from(reasks) << 32);
        let alive = store.unit_health().unwrap_or(1) != 0;
        let faction = store.unit_faction_template();
        let full = (alive && self.was_dead)
            || (faction.is_some() && self.my_faction.is_some() && faction != self.my_faction);
        self.was_dead = !alive;
        if faction.is_some() {
            self.my_faction = faction;
        }
        let swept = self.generation != generation || full;
        self.generation = generation;
        let rel = relations.get();
        let me_unit = relations.me();
        let mut effects = Vec::new();
        for (guid, record) in objects.objects() {
            if guid == me {
                continue;
            }
            let ObjectBody::World { kind, .. } = &record.body else {
                continue;
            };
            let ask = self
                .asks
                .get(&guid)
                .filter(|a| a.allocation == record.allocation)
                .copied();
            let unjudged = *kind == EntityKind::Unit && ask.is_none();
            if !swept && !relations_changed && !self.changed.contains(&guid) && !unjudged {
                continue;
            }
            match kind {
                EntityKind::Unit => {
                    let reaction = me_unit
                        .as_ref()
                        .map_or(benilla_formats::Reaction::Neutral as u8, |me| {
                            rel.reaction(&relations.unit_of(guid, &record.fields), me)
                        });
                    if reaction <= 1 {
                        self.asks.insert(
                            guid,
                            AskKey {
                                allocation: record.allocation,
                                key: None,
                            },
                        );
                        tear_down(quest, guid, &mut effects);
                        continue;
                    }
                    let key = Some(unit_ask_key(&record.fields));
                    let key_moved = ask.map(|a| a.key) != Some(key);
                    if key_moved {
                        self.asks.insert(
                            guid,
                            AskKey {
                                allocation: record.allocation,
                                key,
                            },
                        );
                    }
                    let per_unit = key_moved || full;
                    if per_unit {
                        tear_down(quest, guid, &mut effects);
                    }
                    let flags = record.fields.unit_npc_flags();
                    if (per_unit || swept) && flags & 0x2 != 0 {
                        effects.push(QueryEffect::Send(ClientCommand::QuestgiverStatusQuery {
                            npc: guid,
                        }));
                    }
                    if per_unit && flags & 0x8 != 0 {
                        effects.push(QueryEffect::Send(ClientCommand::TaxiNodeStatusQuery {
                            guid,
                        }));
                    }
                }
                EntityKind::GameObject if swept => {
                    if record.fields.gameobject_flags() & 0x4 != 0
                        && super::gameobjects::strategy::go_reaction(
                            relations.factions,
                            record.fields.gameobject_faction(),
                            Some(store),
                        )
                        .is_none_or(|r| r > 1)
                    {
                        effects.push(QueryEffect::Send(ClientCommand::QuestgiverStatusQuery {
                            npc: guid,
                        }));
                    }
                }
                _ => {}
            }
        }
        self.changed.clear();
        effects
    }

    /// Source death handler's light sweep, at the caller's synchronous point:
    /// after loot closes, before cast cancellation. It never re-asks taxi.
    pub(crate) fn sweep_now(
        &mut self,
        objects: &ObjectWorld,
        relations: &LiveRelations<'_>,
        quest: &mut QuestStatuses,
    ) -> Vec<QueryEffect> {
        let Some(me) = objects.active_player() else {
            return Vec::new();
        };
        let Some(store) = objects.object(me).map(|r| &r.fields) else {
            return Vec::new();
        };
        let rel = relations.get();
        let me_unit = relations.me();
        let mut effects = Vec::new();
        for (guid, record) in objects.objects() {
            if guid == me {
                continue;
            }
            let ObjectBody::World { kind, .. } = &record.body else {
                continue;
            };
            match kind {
                EntityKind::Unit => {
                    let reaction = me_unit
                        .as_ref()
                        .map_or(benilla_formats::Reaction::Neutral as u8, |me| {
                            rel.reaction(&relations.unit_of(guid, &record.fields), me)
                        });
                    if reaction <= 1 {
                        self.asks.insert(
                            guid,
                            AskKey {
                                allocation: record.allocation,
                                key: None,
                            },
                        );
                        tear_down(quest, guid, &mut effects);
                    } else if record.fields.unit_npc_flags() & 0x2 != 0 {
                        effects.push(QueryEffect::Send(ClientCommand::QuestgiverStatusQuery {
                            npc: guid,
                        }));
                    }
                }
                EntityKind::GameObject => {
                    if record.fields.gameobject_flags() & 0x4 != 0
                        && super::gameobjects::strategy::go_reaction(
                            relations.factions,
                            record.fields.gameobject_faction(),
                            Some(store),
                        )
                        .is_none_or(|r| r > 1)
                    {
                        effects.push(QueryEffect::Send(ClientCommand::QuestgiverStatusQuery {
                            npc: guid,
                        }));
                    }
                }
                _ => {}
            }
        }
        effects
    }
}

fn tear_down(quest: &mut QuestStatuses, guid: u64, effects: &mut Vec<QueryEffect>) {
    quest.clear_status(guid);
    effects.push(QueryEffect::ClearFlightMaster { guid });
}

fn unit_ask_key(fields: &ObjectFields) -> u64 {
    u64::from(fields.unit_npc_flags())
        | (u64::from(fields.unit_faction_template().unwrap_or(0)) << 32)
}

fn self_generation(fields: &ObjectFields) -> u64 {
    const FNV_PRIME: u64 = 0x0000_0100_0000_01B3;
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut fold = |v| {
        h ^= v;
        h = h.wrapping_mul(FNV_PRIME);
    };
    fold(u64::from(fields.unit_level().unwrap_or(0)));
    fold(u64::from(fields.player_flags()));
    fold(u64::from(fields.player_money().unwrap_or(0)));
    for slot in 0..benilla_protocol::messages::PLAYER_QUEST_LOG_SLOTS {
        if let Some(s) = fields.player_quest_log(slot) {
            if s.quest_id != 0 {
                fold(u64::from(s.quest_id) ^ (u64::from(s.state) << 32));
            }
        }
    }
    for slot in 0..benilla_protocol::messages::PLAYER_SKILL_SLOTS {
        if let Some(s) = fields.player_skill(slot) {
            if s.skill_id != 0 {
                fold(u64::from(s.skill_id) ^ (u64::from(s.value) << 32));
            }
        }
    }
    for i in 0..23 {
        if let Some(guid) = fields.player_inv_slot(i) {
            fold(guid);
        }
    }
    h
}

impl super::NativeSession {
    /// Quest and flight status share the actual overhead marker. The stock
    /// renderer gives the quest model priority when both owners have a model.
    pub(crate) fn quest_marker_inputs(
        &self,
    ) -> Vec<menilla_world::presentation::actors::quest_markers::QuestMarkerInput> {
        use menilla_world::presentation::actors::quest_markers::QuestMarkerInput;

        let shared = self.shared.borrow();
        let quest = shared.quest_statuses.statuses();
        let flight_masters = &shared.quest_queries.flight_masters;
        quest
            .keys()
            .chain(
                flight_masters
                    .keys()
                    .filter(|&guid| !quest.contains_key(guid)),
            )
            .filter_map(|&guid| {
                let record = shared.objects.object(guid).filter(|r| r.is_unit())?;
                let flight_known = flight_masters
                    .get(&guid)
                    .filter(|status| status.allocation == record.allocation)
                    .map(|status| status.known);
                let status = quest.get(&guid).copied();
                (status.is_some() || flight_known.is_some()).then_some(QuestMarkerInput {
                    guid,
                    status,
                    flight_known,
                    ..Default::default()
                })
            })
            .collect()
    }
}
