//! Descriptor/lifetime portion of source net/objects/update.rs. The live and
//! released tables are canonical; a render entity is not the object's identity.
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{guid, EntityKind, NotifyBlock, ObjectFields, SessionEvent};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Clone, Debug)]
pub enum ObjectBody {
    /// Retain the complete source create (speeds, transport, mover and spline),
    /// alongside the current authoritative pose; no render transform is guessed.
    World {
        kind: EntityKind,
        position: [f32; 3],
        orientation: f32,
        create: Box<SessionEvent>,
    },
    Item {
        container: bool,
    },
}
#[derive(Clone, Debug)]
pub struct ObjectRecord {
    pub fields: ObjectFields,
    pub body: ObjectBody,
    pub motion: super::motion::ObjectMotion,
    pub listed: u64,
    holds: u32,
    release_pending: bool,
}
impl ObjectRecord {
    pub fn is_unit(&self) -> bool {
        matches!(
            self.fields.object_type(),
            Some(ObjectType::Unit | ObjectType::Player)
        )
    }
}

/// Canonical object effects, in source notify order. `Field` includes the
/// source bridge flag: reactivated units have no field-event bridge until slot 3.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObjectNotice {
    Allocated(u64),
    Released(u64),
    Reactivated(u64),
    /// The brought-back object's slot 3, after every block's notify pass.
    ReactivatedEnd(u64),
    Destroyed(u64),
    CreateHook(u64),
    /// One source notify block's display/revive preflight, before its field
    /// watchers. This also runs on a reactivated unit before its bridge returns.
    DisplayWatch(u64),
    Field {
        guid: u64,
        kind: ObjectType,
        index: u16,
        old: u32,
        new: u32,
        bridged: bool,
    },
    SelfArrival(u64),
}
#[derive(Default)]
struct UpdatePass {
    blocks: Vec<(u64, NotifyBlock)>,
    copies: HashMap<u64, Vec<(u16, u32, u32)>>,
    unshown: HashSet<u64>,
    reactivated: Vec<u64>,
}
pub struct ObjectWorld {
    pub(super) live: HashMap<u64, ObjectRecord>,
    released: HashMap<u64, ObjectRecord>,
    reuse: HashMap<u8, VecDeque<u64>>,
    pass: UpdatePass,
    next_listed: u64,
    pub(super) self_guid: Option<u64>,
    active_player: Option<u64>,
    pub(super) mover: Option<u64>,
    pub control_lost: bool,
    pub(super) motion_origin: std::time::Instant,
    pub(super) move_tick: Option<f64>,
    pub(super) motion_effects: Vec<super::motion::MotionEffect>,
}
impl Default for ObjectWorld {
    fn default() -> Self {
        Self {
            live: Default::default(),
            released: Default::default(),
            reuse: Default::default(),
            pass: Default::default(),
            next_listed: 0,
            self_guid: None,
            active_player: None,
            mover: None,
            control_lost: false,
            motion_origin: std::time::Instant::now(),
            move_tick: None,
            motion_effects: Vec::new(),
        }
    }
}
impl ObjectWorld {
    pub fn begin(&mut self, self_guid: u64) {
        *self = Self::default();
        self.self_guid = Some(self_guid);
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    /// Worldport's Objects leg destroys live and released objects, but keeps
    /// the session's self guid and real movement clock resource. The earlier
    /// Sweep leg must run before this call while the old descriptors are live.
    pub fn world_load(&mut self) -> Vec<ObjectNotice> {
        let mut objects: Vec<_> = self
            .live
            .iter()
            .chain(self.released.iter())
            .map(|(&g, r)| (r.listed, g))
            .collect();
        objects.sort_unstable();
        self.live.clear();
        self.released.clear();
        self.reuse.clear();
        self.pass = UpdatePass::default();
        self.active_player = None;
        self.mover = None;
        self.motion_effects.clear();
        objects
            .into_iter()
            .map(|(_, g)| ObjectNotice::Destroyed(g))
            .collect()
    }
    pub fn object(&self, guid: u64) -> Option<&ObjectRecord> {
        self.live.get(&guid)
    }
    pub fn released(&self, guid: u64) -> Option<&ObjectRecord> {
        self.released.get(&guid)
    }
    pub fn objects(&self) -> impl Iterator<Item = (u64, &ObjectRecord)> {
        self.live.iter().map(|(&g, r)| (g, r))
    }
    pub fn active_player(&self) -> Option<u64> {
        self.active_player.filter(|g| self.live.contains_key(g))
    }
    pub fn mover(&self) -> Option<u64> {
        self.mover
    }
    pub(super) fn active_mover(&self) -> Option<u64> {
        if self.control_lost {
            None
        } else {
            self.mover.or(self.active_player())
        }
    }
    pub fn claim_mover(&mut self, guid: u64) -> bool {
        if self.mover == Some(guid) {
            false
        } else {
            if let Some(old) = self.mover {
                self.clear_controlled(old);
            }
            self.mover = Some(guid);
            true
        }
    }
    /// Commit source OnActiveArrival at its position in the notify walk, rather
    /// than while constructing the entire packet's notice vector. Earlier
    /// field callbacks must still read the preceding control state.
    pub fn arrive(&mut self, guid: u64) -> bool {
        if self.self_guid != Some(guid)
            || !self
                .live
                .get(&guid)
                .is_some_and(|r| r.fields.created_as() == Some(ObjectType::Player))
        {
            return false;
        }
        let changed = self.control_lost;
        self.control_lost = false;
        changed
    }
    /// The source's play-state hold: an out-of-range/destroy while held marks
    /// pending and releases only when the last owner lets go.
    pub fn hold(&mut self, guid: u64) -> bool {
        if let Some(r) = self.live.get_mut(&guid) {
            r.holds += 1;
            true
        } else {
            false
        }
    }
    pub fn unhold(&mut self, guid: u64) -> Vec<ObjectNotice> {
        let release = self.live.get_mut(&guid).is_some_and(|r| {
            r.holds = r.holds.saturating_sub(1);
            r.holds == 0 && r.release_pending
        });
        let mut notices = Vec::new();
        if release {
            self.release(guid, &mut notices);
        }
        notices
    }
    fn take_released(&mut self, guid: u64) -> Option<ObjectRecord> {
        let r = self.released.remove(&guid)?;
        if let Some(q) = self.reuse.get_mut(&type_id(r.fields.created_as())) {
            q.retain(|g| *g != guid);
        }
        Some(r)
    }
    fn relist(&mut self, r: &mut ObjectRecord) {
        self.next_listed += 1;
        r.listed = self.next_listed;
        r.release_pending = false;
    }
    fn reactivate(&mut self, guid: u64, mut r: ObjectRecord, out: &mut Vec<ObjectNotice>) {
        self.relist(&mut r);
        self.live.insert(guid, r);
        self.pass.reactivated.push(guid);
        out.push(ObjectNotice::Reactivated(guid));
    }
    fn release(&mut self, guid: u64, out: &mut Vec<ObjectNotice>) {
        if self.live.get(&guid).is_some_and(|r| r.holds > 0) {
            self.live.get_mut(&guid).unwrap().release_pending = true;
            return;
        }
        let Some(mut r) = self.live.remove(&guid) else {
            return;
        };
        r.motion.release();
        self.reuse
            .entry(type_id(r.fields.created_as()))
            .or_default()
            .push_back(guid);
        self.released.insert(guid, r);
        if self.mover == Some(guid) {
            self.mover = None;
        }
        if self.active_player == Some(guid) {
            self.active_player = None;
        }
        out.push(ObjectNotice::Released(guid));
    }
    fn notify_block(&mut self, guid: u64, block: NotifyBlock) {
        if !guid::first_pass(guid) {
            self.pass.blocks.push((guid, block));
        }
    }
    fn create(
        &mut self,
        guid: u64,
        fields: &ObjectFields,
        body: ObjectBody,
        block: NotifyBlock,
        out: &mut Vec<ObjectNotice>,
    ) {
        let mut moved = Vec::new();
        if let Some(r) = self.live.get_mut(&guid) {
            r.release_pending = false;
            write_fields(&mut r.fields, fields.clone(), &mut moved);
            // Existing non-units keep their pose; only a unit accepts a create's movement.
            if r.is_unit() {
                r.body = body;
            }
        } else if let Some(mut r) = self.take_released(guid) {
            write_fields(&mut r.fields, fields.clone(), &mut moved);
            if matches!(
                &body,
                ObjectBody::World {
                    kind: EntityKind::Unit | EntityKind::Player,
                    ..
                }
            ) {
                r.body = body;
            }
            self.reactivate(guid, r, out);
        } else {
            if self.self_guid != Some(guid) {
                if let Some(old) = self
                    .reuse
                    .get_mut(&type_id(fields.created_as()))
                    .and_then(VecDeque::pop_front)
                {
                    self.released.remove(&old);
                    out.push(ObjectNotice::Destroyed(old));
                }
            }
            let mut r = ObjectRecord {
                fields: fields.clone(),
                body,
                motion: Default::default(),
                listed: 0,
                holds: 0,
                release_pending: false,
            };
            self.relist(&mut r);
            self.live.insert(guid, r);
            self.pass.unshown.insert(guid);
            out.push(ObjectNotice::Allocated(guid));
        }
        self.pass.copies.insert(guid, moved);
        // Our actual object is tagged by the write, before its notify hook.
        // Arrival and its signals still wait for that hook.
        if self.self_guid == Some(guid)
            && self
                .live
                .get(&guid)
                .is_some_and(|r| r.fields.created_as() == Some(ObjectType::Player))
        {
            self.active_player = Some(guid);
        }
        self.notify_block(guid, block);
    }
    /// Apply exactly one decoded event. `None` leaves that event to another real
    /// subsystem; `Some` completes this handler before the next event may run.
    pub fn apply(&mut self, event: &SessionEvent) -> Option<Vec<ObjectNotice>> {
        self.apply_at(event, std::time::Instant::now(), None)
    }
    /// The same packet handler with the source real-time clock and, when loaded,
    /// the actual movement/collision audience. Existing descriptor notices keep
    /// their packet order; a frame advance is a separate post-ingress operation.
    pub fn apply_at(
        &mut self,
        event: &SessionEvent,
        now: std::time::Instant,
        world: Option<&dyn super::motion::MotionWorld>,
    ) -> Option<Vec<ObjectNotice>> {
        let mut out = Vec::new();
        match event {
            SessionEvent::ObjectCreate {
                guid,
                kind,
                position,
                orientation,
                fields,
                ..
            } => self.create(
                *guid,
                fields,
                ObjectBody::World {
                    kind: *kind,
                    position: *position,
                    orientation: *orientation,
                    create: Box::new(event.clone()),
                },
                NotifyBlock::Create(*kind),
                &mut out,
            ),
            SessionEvent::ItemCreate {
                guid,
                container,
                fields,
            } => self.create(
                *guid,
                fields,
                ObjectBody::Item {
                    container: *container,
                },
                NotifyBlock::ItemCreate,
                &mut out,
            ),
            SessionEvent::ObjectValues { guid, fields } => {
                if !self.live.contains_key(guid) {
                    if let Some(r) = self.take_released(*guid) {
                        self.reactivate(*guid, r, &mut out);
                    }
                }
                if let Some(r) = self.live.get_mut(guid) {
                    r.release_pending = false;
                    r.motion.descriptor_scale(fields);
                    let mut moved = Vec::new();
                    write_fields(&mut r.fields, fields.clone(), &mut moved);
                    self.pass.copies.insert(*guid, moved);
                }
                self.notify_block(
                    *guid,
                    NotifyBlock::Values(fields.raw_fields().map(|(i, _)| i).collect()),
                );
            }
            SessionEvent::ObjectNotify { guid, block } => {
                self.pass.blocks.push((*guid, block.clone()))
            }
            SessionEvent::ObjectMove {
                guid,
                position,
                orientation,
            } => {
                if self.active_mover() != Some(*guid) {
                    if !self.live.contains_key(guid) {
                        if let Some(r) = self.take_released(*guid) {
                            self.reactivate(*guid, r, &mut out);
                        }
                    }
                    if let Some(r) = self.live.get_mut(guid) {
                        r.release_pending = false;
                        r.motion.spline = None;
                        r.motion.one_off_pose(*orientation);
                        if let ObjectBody::World {
                            position: p,
                            orientation: o,
                            ..
                        } = &mut r.body
                        {
                            *p = *position;
                            *o = *orientation;
                        }
                    }
                }
            }
            SessionEvent::ObjectsNear(guids) => {
                for guid in guids {
                    if self.self_guid == Some(*guid) {
                        continue;
                    }
                    if let Some(r) = self.live.get_mut(guid) {
                        r.release_pending = false;
                    } else if let Some(r) = self.take_released(*guid) {
                        self.reactivate(*guid, r, &mut out);
                    }
                }
            }
            SessionEvent::ObjectsRemoved(guids) => {
                // Source 0x465f10: ordinary guids first, except our own player;
                // then 0x465f75's first-pass guids, with no self exception.
                for guid in guids.iter().filter(|g| !guid::first_pass(**g)) {
                    if self.self_guid == Some(*guid) {
                        continue;
                    }
                    self.release(*guid, &mut out);
                }
                for guid in guids.iter().filter(|g| guid::first_pass(**g)) {
                    self.release(*guid, &mut out);
                }
            }
            SessionEvent::ObjectDestroyed(guid) => {
                if self.take_released(*guid).is_some() {
                    out.push(ObjectNotice::Destroyed(*guid));
                } else if self.live.get(guid).is_some_and(|r| r.holds > 0) {
                    self.live.get_mut(guid).unwrap().release_pending = true;
                } else if self.live.remove(guid).is_some() {
                    if self.mover == Some(*guid) {
                        self.mover = None;
                    }
                    if self.active_player == Some(*guid) {
                        self.active_player = None;
                    }
                    out.push(ObjectNotice::Destroyed(*guid));
                }
            }
            SessionEvent::ObjectUpdateEnd => {
                let mut pass = std::mem::take(&mut self.pass);
                let away: HashSet<_> = pass.reactivated.iter().copied().collect();
                for (guid, block) in pass.blocks {
                    let Some(record) = self.live.get(&guid) else {
                        continue;
                    };
                    match block {
                        NotifyBlock::Create(_) | NotifyBlock::ItemCreate
                            if pass.unshown.remove(&guid) =>
                        {
                            out.push(ObjectNotice::CreateHook(guid));
                            if self.self_guid == Some(guid)
                                && record.fields.created_as() == Some(ObjectType::Player)
                            {
                                self.active_player = Some(guid);
                                out.push(ObjectNotice::SelfArrival(guid));
                            }
                        }
                        block => {
                            let Some(kind) = record.fields.created_as() else {
                                continue;
                            };
                            if let Some(moved) = pass.copies.get(&guid) {
                                let sent = |index: u16| match &block {
                                    NotifyBlock::Values(sent) => sent.contains(&index),
                                    _ => true,
                                };
                                // Source notify resolves the display once before
                                // the entry/type watchers, for this original block.
                                // The field-event bridge gate does not stop these.
                                if matches!(kind, ObjectType::Unit | ObjectType::Player)
                                    && moved.iter().any(|&(index, old, new)| {
                                        sent(index)
                                            && (index
                                                == benilla_protocol::field::FIELD_UNIT_DISPLAYID
                                                || (index
                                                    == benilla_protocol::field::FIELD_UNIT_HEALTH
                                                    && old as i32 <= 0
                                                    && new as i32 > 0))
                                    })
                                {
                                    out.push(ObjectNotice::DisplayWatch(guid));
                                }
                                for &(index, old, new) in moved {
                                    if sent(index) {
                                        out.push(ObjectNotice::Field {
                                            guid,
                                            kind,
                                            index,
                                            old,
                                            new,
                                            bridged: !away.contains(&guid),
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                for guid in pass.reactivated {
                    out.push(ObjectNotice::ReactivatedEnd(guid));
                }
            }
            _ => {
                self.motion_event(event, now, world)?;
            }
        }
        if let SessionEvent::ObjectCreate { guid, .. } = event {
            self.seed_motion(*guid, event, now);
        }
        Some(out)
    }
}
fn write_fields(store: &mut ObjectFields, delta: ObjectFields, moved: &mut Vec<(u16, u32, u32)>) {
    if store.created_as().is_none() {
        store.merge(delta);
    } else {
        store.merge_diff(delta, |i, o, n| moved.push((i, o, n)));
    }
}
fn type_id(ty: Option<ObjectType>) -> u8 {
    match ty {
        None | Some(ObjectType::Object) => 0,
        Some(ObjectType::Item) => 1,
        Some(ObjectType::Container) => 2,
        Some(ObjectType::Unit) => 3,
        Some(ObjectType::Player) => 4,
        Some(ObjectType::GameObject) => 5,
        Some(ObjectType::DynamicObject) => 6,
        Some(ObjectType::Corpse) => 7,
    }
}

#[cfg(test)]
mod names_watch_tests {
    use super::*;

    #[test]
    fn display_preflight_keeps_original_blocks_and_runs_before_an_unbridged_entry() {
        let mut world = ObjectWorld::default();
        let guid = u64::from(guid::HIGH_UNIT) << 48 | 299 << 24 | 1;
        world.apply(&SessionEvent::ObjectCreate {
            guid,
            kind: EntityKind::Unit,
            display_id: Some(10),
            position: [0.; 3],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&[(2, 9), (3, 299), (22, u32::MAX), (131, 10)])
                .into_created(ObjectType::Unit),
        });
        assert_eq!(
            world.apply(&SessionEvent::ObjectUpdateEnd).unwrap(),
            [ObjectNotice::CreateHook(guid)]
        );
        world.apply(&SessionEvent::ObjectsRemoved(vec![guid]));
        world.apply(&SessionEvent::ObjectValues {
            guid,
            fields: ObjectFields::from_pairs(&[(3, 300), (22, 1), (131, 11)]),
        });
        // These remain separate notify blocks even for the same guid. Only
        // the last block includes a display edge; an entry alone is no rebuild.
        world.apply(&SessionEvent::ObjectNotify {
            guid,
            block: NotifyBlock::Values(vec![3]),
        });
        world.apply(&SessionEvent::ObjectNotify {
            guid,
            block: NotifyBlock::Values(vec![131]),
        });
        let notices = world.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
        assert!(matches!(notices.as_slice(), [
            ObjectNotice::DisplayWatch(g),
            ObjectNotice::Field { index: 3, bridged: false, .. },
            ObjectNotice::Field { index: 22, old: u32::MAX, new: 1, bridged: false, .. },
            ObjectNotice::Field { index: 131, bridged: false, .. },
            ObjectNotice::Field { index: 3, bridged: false, .. },
            ObjectNotice::DisplayWatch(g2),
            ObjectNotice::Field { index: 131, bridged: false, .. },
            ObjectNotice::ReactivatedEnd(g3),
        ] if *g == guid && *g2 == guid && *g3 == guid));

        world.apply(&SessionEvent::ObjectValues {
            guid,
            fields: ObjectFields::from_pairs(&[(22, 2)]),
        });
        assert!(matches!(
            world
                .apply(&SessionEvent::ObjectUpdateEnd)
                .unwrap()
                .as_slice(),
            [ObjectNotice::Field {
                index: 22,
                old: 1,
                new: 2,
                bridged: true,
                ..
            }]
        ));
        world.apply(&SessionEvent::ObjectValues {
            guid,
            fields: ObjectFields::from_pairs(&[(22, u32::MAX)]),
        });
        world.apply(&SessionEvent::ObjectUpdateEnd);
        world.apply(&SessionEvent::ObjectValues {
            guid,
            fields: ObjectFields::from_pairs(&[(22, 1)]),
        });
        assert!(matches!(
            world.apply(&SessionEvent::ObjectUpdateEnd).unwrap().as_slice(),
            [ObjectNotice::DisplayWatch(g), ObjectNotice::Field { index: 22, .. }]
                if *g == guid
        ));
    }
}
