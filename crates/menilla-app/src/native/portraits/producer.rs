//! Mark producers at the real canonical notice/body publication places.
//! Source portrait/drain::Seen keys body lifetime by actual render Entity.
use super::{EntityKey, PortraitMarks, UnitKey};
use benilla_protocol::{ObjectFields, field};
use menilla_session::world::{ObjectNotice, ObjectRecord, ObjectWorld};
use menilla_world::WorldView;
use std::collections::HashMap;
#[derive(Default)]
pub(super) struct Seen {
    bodies: HashMap<EntityKey, u32>,
    entities: HashMap<(u64, u64), EntityKey>,
    looks: HashMap<(u64, u64), Look>,
    worn: HashMap<(u64, u64), ([u32; 11], bool, bool)>,
    durability: HashMap<(u64, u64), Option<u32>>,
}
#[derive(PartialEq, Eq)]
struct Look {
    worn: [Option<u32>; 14],
    helm: bool,
    cloak: bool,
    enchants: [[Option<u32>; 7]; 3],
    flags: [u16; 3],
    guild: u32,
    stamp: u32,
}
impl Look {
    fn read(f: &ObjectFields) -> Self {
        Self {
            worn: std::array::from_fn(|i| {
                f.player_visible_item_entry([0, 2, 3, 4, 5, 6, 7, 8, 9, 14, 15, 16, 17, 18][i])
            }),
            helm: f.player_hides_helm(),
            cloak: f.player_hides_cloak(),
            enchants: std::array::from_fn(|i| {
                std::array::from_fn(|j| f.player_visible_item_enchant(15 + i as u8, j as u8))
            }),
            flags: std::array::from_fn(|i| f.player_visible_item_flags(15 + i as u8)),
            guild: f.player_guild_id(),
            stamp: f.player_guild_timestamp(),
        }
    }
}
impl Seen {
    fn record_body(&mut self, unit: UnitKey, display: u32, marks: &mut PortraitMarks) {
        if let Some(old) = self
            .entities
            .insert((unit.guid, unit.allocation), unit.entity)
            .filter(|old| *old != unit.entity)
        {
            self.bodies.remove(&old);
        }
        if self.bodies.insert(unit.entity, display) != Some(display) {
            marks.mark(unit.guid);
        }
    }
    pub fn body_ready(
        &mut self,
        guid: u64,
        object: &ObjectRecord,
        world: &WorldView,
        marks: &mut PortraitMarks,
    ) {
        if !object.is_unit() || world.client_actor_model(guid).is_none() {
            return;
        }
        let Some(body) = world.client_actor_portrait(guid) else {
            return;
        };
        let Some(unit) = UnitKey::current(world, guid, object.allocation) else {
            return;
        };
        self.record_body(unit, body.display, marks);
        if object
            .fields
            .object_type_mask()
            .is_some_and(|m| m & 0x10 != 0)
        {
            if let Some(worn) = world.client_actor_portrait_worn(guid) {
                if self.worn.insert((guid, object.allocation), worn) != Some(worn) {
                    marks.mark(guid);
                }
            }
        }
    }
    pub fn observe(
        &mut self,
        notice: &ObjectNotice,
        objects: &ObjectWorld,
        marks: &mut PortraitMarks,
    ) {
        if let ObjectNotice::Released(guid) | ObjectNotice::Destroyed(guid) = *notice {
            self.entities.retain(|(g, _), entity| {
                if *g == guid {
                    self.bodies.remove(entity);
                    false
                } else {
                    true
                }
            });
            self.looks.retain(|(g, _), _| *g != guid);
            self.durability.retain(|(g, _), _| *g != guid);
            self.worn.retain(|(g, _), _| *g != guid);
            return;
        }
        let (guid, look_visit, item_visit, creating) = match notice {
            ObjectNotice::CreateHook(guid) => (*guid, true, true, true),
            ObjectNotice::ReactivatedEnd(guid) => (*guid, true, true, false),
            ObjectNotice::Field {
                guid,
                index,
                notify,
                ..
            }
            | ObjectNotice::FieldVisit {
                guid,
                index,
                notify,
                ..
            } => {
                // Notify snapshots already contain the complete block. Compare
                // only at its actual first visited dword, including unchanged visits.
                let visible = field::FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR
                    ..field::FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR + 19 * 12;
                let look = notify.first_changed_visit(visible) == Some(*index)
                    || matches!(*index, field::FIELD_PLAYER_FLAGS | 191 | 197);
                (*guid, look, *index == 46, false)
            }
            _ => return,
        };
        let Some(object) = objects.object(guid) else {
            return;
        };
        let f = &object.fields;
        let key = (guid, object.allocation);
        if look_visit && f.object_type_mask().is_some_and(|m| m & 0x10 != 0) {
            let look = Look::read(f);
            if self.looks.get(&key) != Some(&look) {
                self.looks.insert(key, look);
                marks.mark(guid);
            }
        }
        if item_visit && f.is_item() {
            let now = f.item_durability();
            let previous = self.durability.insert(key, now);
            if !creating && previous.is_some_and(|was| was != now) {
                let owner = f.item_owner().unwrap_or(0);
                if objects
                    .object(owner)
                    .is_some_and(|o| o.fields.object_type_mask().is_some_and(|m| m & 0x10 != 0))
                {
                    marks.mark(owner);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::{EntityKind, SessionEvent, messages::ObjectType};
    fn feed(
        seen: &mut Seen,
        marks: &mut PortraitMarks,
        objects: &mut ObjectWorld,
        event: SessionEvent,
    ) {
        let notices = objects.apply(&event).unwrap();
        for n in &notices {
            seen.observe(n, objects, marks);
        }
        let notices = objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
        for n in &notices {
            seen.observe(n, objects, marks);
        }
    }
    #[test]
    fn same_pump_release_reactivation_same_allocation_requires_new_actual_entity_bake() {
        use super::super::{Booth, Look};
        let mut engine = myth::prelude::Engine::default();
        let scene_handle = engine.scene_manager.create_scene();
        let scene = engine.scene_manager.get_scene_mut(scene_handle).unwrap();
        let old_entity = scene.create_node();
        scene.push_root_node(old_entity);
        let new_entity = scene.create_node();
        scene.push_root_node(new_entity);
        let mut seen = Seen::default();
        let mut marks = PortraitMarks::default();
        let mut objects = ObjectWorld::default();
        objects.begin(1);
        feed(
            &mut seen,
            &mut marks,
            &mut objects,
            SessionEvent::ObjectCreate {
                guid: 2,
                kind: EntityKind::Unit,
                display_id: Some(49),
                position: [0.; 3],
                orientation: 0.,
                scale: 1.,
                speeds: None,
                mover: None,
                transport_progress: None,
                transport: None,
                spline: None,
                fields: ObjectFields::from_pairs(&[(0, 2), (2, 9), (131, 49)])
                    .into_created(ObjectType::Unit),
            },
        );
        let allocation = objects.object(2).unwrap().allocation;
        let old = UnitKey {
            guid: 2,
            allocation,
            entity: EntityKey {
                scene: scene_handle,
                entity: old_entity,
            },
        };
        seen.record_body(old, 49, &mut marks);
        marks.pending.clear();
        let mut booth = Booth::default();
        booth.unit = Some(old);
        booth.look = Some(Look {
            unit: old,
            key: "same-authored-body".into(),
        });
        assert!(
            booth.keeps_loading(Some(old)),
            "one actual entity rebuilding may keep its bake"
        );
        // Both real packet paths run before another presentation frame. Kept
        // reactivation retains canonical allocation but creates a new Entity.
        feed(
            &mut seen,
            &mut marks,
            &mut objects,
            SessionEvent::ObjectsRemoved(vec![2]),
        );
        assert!(objects.object(2).is_none());
        assert!(!seen.bodies.contains_key(&old.entity));
        feed(
            &mut seen,
            &mut marks,
            &mut objects,
            SessionEvent::ObjectsNear(vec![2]),
        );
        assert_eq!(objects.object(2).unwrap().allocation, allocation);
        let new = UnitKey {
            entity: EntityKey {
                scene: scene_handle,
                entity: new_entity,
            },
            ..old
        };
        assert!(
            !booth.keeps_loading(Some(new)),
            "pending new body cannot keep the previous Entity booth directly"
        );
        assert!(
            marks.pending.is_empty(),
            "no ready-body producer ran while its body was pending"
        );
        seen.record_body(new, 49, &mut marks);
        assert_eq!(
            marks.pending,
            vec![2],
            "new Entity Added-body marks even at unchanged display/allocation"
        );
        assert!(
            booth.needs_bake(new, "same-authored-body"),
            "ready same-key new Entity must rebake original source model"
        );
        marks.pending.clear();
        seen.record_body(new, 49, &mut marks);
        assert!(
            marks.pending.is_empty(),
            "unchanged ready body marks only once"
        );
        booth.unit = Some(new);
        booth.look = Some(Look {
            unit: new,
            key: "same-authored-body".into(),
        });
        assert!(!booth.needs_bake(new, "same-authored-body"));
        assert!(booth.keeps_loading(Some(new)));
        let next_scene = engine.scene_manager.create_scene();
        let node = engine
            .scene_manager
            .get_scene_mut(next_scene)
            .unwrap()
            .create_node();
        let ported = UnitKey {
            entity: EntityKey {
                scene: next_scene,
                entity: node,
            },
            ..new
        };
        assert!(
            !booth.keeps_loading(Some(ported)),
            "node keys are never global across Scene domains"
        );
    }
    #[test]
    fn real_notify_places_ignore_nonvisual_slots_and_first_item_create_but_mark_worn_and_durability()
     {
        let mut seen = Seen::default();
        let mut marks = PortraitMarks::default();
        let mut objects = ObjectWorld::default();
        objects.begin(1);
        feed(
            &mut seen,
            &mut marks,
            &mut objects,
            SessionEvent::ObjectCreate {
                guid: 1,
                kind: EntityKind::Player,
                display_id: Some(49),
                position: [0.; 3],
                orientation: 0.,
                scale: 1.,
                speeds: None,
                mover: None,
                transport_progress: None,
                transport: None,
                spline: None,
                fields: ObjectFields::from_pairs(&[(0, 1), (2, 0x19), (131, 49)])
                    .into_created(ObjectType::Player),
            },
        );
        marks.pending.clear();
        let visible = field::FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR;
        feed(
            &mut seen,
            &mut marks,
            &mut objects,
            SessionEvent::ObjectValues {
                guid: 1,
                fields: ObjectFields::from_pairs(&[(visible + 2 + 12 * 10, 999)]),
            },
        );
        assert!(
            marks.pending.is_empty(),
            "a ring changes no source worn/weapon visual"
        );
        feed(
            &mut seen,
            &mut marks,
            &mut objects,
            SessionEvent::ObjectValues {
                guid: 1,
                fields: ObjectFields::from_pairs(&[(visible + 2 + 12 * 18, 123)]),
            },
        );
        assert_eq!(marks.pending, vec![1]);
        marks.pending.clear();
        feed(
            &mut seen,
            &mut marks,
            &mut objects,
            SessionEvent::ItemCreate {
                guid: 7,
                container: false,
                fields: ObjectFields::from_pairs(&[(0, 7), (2, 3), (6, 1), (46, 21)])
                    .into_created(ObjectType::Item),
            },
        );
        assert!(
            marks.pending.is_empty(),
            "a create seeds durability without watcher mark"
        );
        feed(
            &mut seen,
            &mut marks,
            &mut objects,
            SessionEvent::ObjectValues {
                guid: 7,
                fields: ObjectFields::from_pairs(&[(46, 20)]),
            },
        );
        assert_eq!(
            marks.pending,
            vec![1],
            "actual durability watcher marks its held player owner"
        );
    }
}
