//! Descriptor/lifetime portion of source net/objects/update.rs. The live and
//! released tables are canonical; a render entity is not the object's identity.
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{EntityKind, NotifyBlock, ObjectFields, SessionEvent, guid};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, OnceLock};

const REUSE_STALE_SLACK: usize = 64;

#[derive(Clone, Debug)]
pub enum ObjectBody {
    /// Retain the complete source create (speeds, transport, mover and spline),
    /// alongside the current authoritative pose; no render transform is guessed.
    World {
        kind: EntityKind,
        /// Source NetEntity's committed display, distinct from the raw
        /// descriptor and original create; Kept preserves this value.
        display_id: Option<u32>,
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
    /// Canonical allocation identity. Re-listing/reactivation never changes it.
    pub allocation: u64,
    holds: u32,
    /// The model's play hold sampled at the last release request. Independent
    /// owners can acquire or relinquish counted holds during the same play.
    play_hold: bool,
    release_pending: bool,
}

/// Original notify-block facts. A multiword watcher compares the last write's
/// whole copy, but runs at the first field its original block visited, even if
/// that particular dword did not change. Shared by that block's field notices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotifyContext {
    sent: Option<Arc<[u16]>>,
    moved: Arc<[(u16, u32, u32)]>,
}
impl NotifyContext {
    /// Source Notified::fired for a whole-dword range, without schema policy.
    pub fn first_changed_visit(&self, range: std::ops::Range<u16>) -> Option<u16> {
        if !self
            .moved
            .iter()
            .any(|&(index, old, new)| range.contains(&index) && old != new)
        {
            return None;
        }
        match &self.sent {
            Some(sent) => range
                .into_iter()
                .find(|index| sent.binary_search(index).is_ok()),
            None => Some(range.start),
        }
    }
    /// The source's last-write copy for any dword in this notify block.
    pub fn edge(&self, index: u16) -> Option<(u32, u32)> {
        self.moved
            .binary_search_by_key(&index, |&(field, _, _)| field)
            .ok()
            .map(|at| (self.moved[at].1, self.moved[at].2))
    }
}
impl ObjectRecord {
    pub fn release_pending(&self) -> bool {
        self.release_pending
    }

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
        notify: Arc<NotifyContext>,
    },
    /// A real notify visit with no edge at this dword. A changed multiword
    /// range can still fire here; this is not an invented field-value change.
    FieldVisit {
        guid: u64,
        kind: ObjectType,
        index: u16,
        bridged: bool,
        notify: Arc<NotifyContext>,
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
    listed_guids: OnceLock<Arc<[u64]>>,
    released: HashMap<u64, ObjectRecord>,
    // Per-type FIFO of (GUID, listing). A new listing follows each reactivation,
    // so an older release can never retire the newly released same GUID.
    reuse: HashMap<u8, VecDeque<(u64, u64)>>,
    stale_reuse_entries: usize,
    pass: UpdatePass,
    next_listed: u64,
    next_allocation: u64,
    pub(super) self_guid: Option<u64>,
    active_player: Option<u64>,
    pub(super) mover: Option<u64>,
    pub control_lost: bool,
    pub(super) motion_origin: std::time::Instant,
    pub(super) move_tick: Option<f64>,
    pub(super) motion_effects: Vec<super::motion::MotionEffect>,
    deactivated_motion: Vec<super::motion::MotionHandoff>,
}
impl Default for ObjectWorld {
    fn default() -> Self {
        Self {
            live: Default::default(),
            listed_guids: Default::default(),
            released: Default::default(),
            reuse: Default::default(),
            stale_reuse_entries: 0,
            pass: Default::default(),
            next_listed: 0,
            next_allocation: 0,
            self_guid: None,
            active_player: None,
            mover: None,
            control_lost: false,
            motion_origin: std::time::Instant::now(),
            move_tick: None,
            motion_effects: Vec::new(),
            deactivated_motion: Vec::new(),
        }
    }
}
impl ObjectWorld {
    pub fn begin(&mut self, self_guid: u64) {
        let next_allocation = self.next_allocation;
        *self = Self::default();
        self.next_allocation = next_allocation;
        self.self_guid = Some(self_guid);
    }
    pub fn clear(&mut self) {
        let next_allocation = self.next_allocation;
        *self = Self::default();
        self.next_allocation = next_allocation;
    }
    /// Worldport's Objects leg destroys live and released objects, but keeps
    /// the session's self guid and real movement clock resource. The earlier
    /// Sweep leg must run before this call while the old descriptors are live.
    pub fn world_load(&mut self) -> Vec<ObjectNotice> {
        self.world_load_except(None)
    }
    /// Keep the live allocation selected by the ridden ship's timetable owner.
    /// Its pose survives for the explicit transfer seat, but the ordinary ride
    /// frame needs a new clock and a destination-map sample before it can resume.
    /// Invalid identity or an unarmed or unanchored ship leaves the world alone.
    pub fn world_load_retaining_transport(
        &mut self,
        guid: u64,
        allocation: u64,
    ) -> Option<Vec<ObjectNotice>> {
        self.armed_transport_frame(guid)?;
        let record = self
            .live
            .get_mut(&guid)
            .filter(|record| record.allocation == allocation)
            .filter(|record| record.fields.gameobject_type_id() == 15)?;
        record.motion.clear_transport_anchor_for_worldport()?;
        Some(self.world_load_except(Some(guid)))
    }
    fn world_load_except(&mut self, retained: Option<u64>) -> Vec<ObjectNotice> {
        let mut objects: Vec<_> = self
            .live
            .iter()
            .chain(self.released.iter())
            .map(|(&g, r)| (r.listed, g))
            .filter(|(_, g)| Some(*g) != retained)
            .collect();
        objects.sort_unstable();
        self.live.retain(|guid, _| Some(*guid) == retained);
        self.listed_guids.take();
        self.released.clear();
        self.reuse.clear();
        self.stale_reuse_entries = 0;
        self.pass = UpdatePass::default();
        self.active_player = None;
        self.mover = None;
        self.motion_effects.clear();
        self.deactivated_motion.clear();
        objects
            .into_iter()
            .map(|(_, g)| ObjectNotice::Destroyed(g))
            .collect()
    }
    pub fn object(&self, guid: u64) -> Option<&ObjectRecord> {
        self.live.get(&guid)
    }
    /// SMSG_READ_ITEM_OK marks the current item's descriptor as read.
    pub fn mark_read_item(&mut self, guid: u64) -> bool {
        let Some(record) = self.live.get_mut(&guid).filter(|r| r.fields.is_item()) else {
            return false;
        };
        const ITEM_FLAGS: u16 = 21;
        const READ: u32 = 0x2;
        let flags = record.fields.item_flags().unwrap_or(0) | READ;
        record.fields.merge(ObjectFields::from_pairs(&[(ITEM_FLAGS, flags)]));
        true
    }

    pub fn released(&self, guid: u64) -> Option<&ObjectRecord> {
        self.released.get(&guid)
    }
    /// The actual visuals rung commits source NetEntity metadata only. It
    /// never rewrites the descriptor, original wire create or another lifetime.
    pub fn commit_source_display(
        &mut self,
        guid: u64,
        allocation: u64,
        display: Option<u32>,
    ) -> bool {
        let Some(record) = self
            .live
            .get_mut(&guid)
            .filter(|r| r.allocation == allocation)
        else {
            return false;
        };
        let ObjectBody::World {
            kind: EntityKind::Unit | EntityKind::Player,
            display_id,
            ..
        } = &mut record.body
        else {
            return false;
        };
        if *display_id == display {
            return false;
        }
        *display_id = display;
        true
    }
    /// Ephemeral source component handoffs, drained by the actual backend at
    /// this notify place. They are not another held/released object registry.
    pub fn take_deactivated_motion(&mut self) -> Vec<super::motion::MotionHandoff> {
        std::mem::take(&mut self.deactivated_motion)
    }
    pub fn objects(&self) -> impl Iterator<Item = (u64, &ObjectRecord)> {
        self.live.iter().map(|(&g, r)| (g, r))
    }
    /// Live GUIDs in source listing order, shared by motion, pose and picking.
    /// Taking an owned snapshot does not keep an object's pose or fields alive.
    pub fn listed_guids(&self) -> &Arc<[u64]> {
        self.listed_guids.get_or_init(|| {
            let mut listed: Vec<_> = self.live.iter().map(|(&g, r)| (r.listed, g)).collect();
            listed.sort_unstable();
            listed.into_iter().map(|(_, guid)| guid).collect()
        })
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
        self.unhold_observed(guid, &mut |_, _| {})
    }
    /// The actual deferred release has the same pre-deactivate observer as a
    /// packet release; a still-held object has no deactivate side effects.
    pub fn unhold_observed(
        &mut self,
        guid: u64,
        before_deactivate: &mut dyn FnMut(&ObjectWorld, u64),
    ) -> Vec<ObjectNotice> {
        if let Some(r) = self.live.get_mut(&guid) {
            r.holds = r.holds.saturating_sub(1);
        }
        self.release_if_ready(guid, before_deactivate)
    }

    /// The animation driver has finished its play on this live allocation.
    /// A subsequent values, create, movement or near block may already have
    /// cancelled the pending release while the clip continued.
    pub fn release_after_play_observed(
        &mut self,
        guid: u64,
        allocation: u64,
        before_deactivate: &mut dyn FnMut(&ObjectWorld, u64),
    ) -> Vec<ObjectNotice> {
        let Some(r) = self
            .live
            .get_mut(&guid)
            .filter(|r| r.allocation == allocation)
        else {
            return Vec::new();
        };
        r.play_hold = false;
        self.release_if_ready(guid, before_deactivate)
    }

    fn release_if_ready(
        &mut self,
        guid: u64,
        before_deactivate: &mut dyn FnMut(&ObjectWorld, u64),
    ) -> Vec<ObjectNotice> {
        let mut notices = Vec::new();
        if self
            .live
            .get(&guid)
            .is_some_and(|r| r.release_pending && r.holds == 0 && !r.play_hold)
        {
            self.release_unheld(guid, &mut notices, before_deactivate);
        }
        notices
    }
    fn take_released(&mut self, guid: u64) -> Option<ObjectRecord> {
        let record = self.released.remove(&guid)?;
        // Upstream 49efb233 leaves the entry stale instead of walking the queue
        // at each take (the source unlinks here at 0x464635 and 0x46464c).
        self.stale_reuse_entries += 1;
        self.compact_reuse_if_needed();
        Some(record)
    }
    /// A new allocation frees the oldest released object of its type (0x466e55).
    fn free_oldest_released(&mut self, kind: u8) -> Option<u64> {
        let queue = self.reuse.get_mut(&kind)?;
        while let Some((guid, listed)) = queue.pop_front() {
            if self
                .released
                .get(&guid)
                .is_some_and(|record| record.listed == listed)
            {
                self.released.remove(&guid);
                self.compact_reuse_if_needed();
                return Some(guid);
            }
            self.stale_reuse_entries -= 1;
        }
        None
    }
    fn compact_reuse_if_needed(&mut self) {
        if self.stale_reuse_entries <= self.released.len() + REUSE_STALE_SLACK {
            return;
        }
        let released = &self.released;
        for queue in self.reuse.values_mut() {
            queue.retain(|(guid, listed)| {
                released
                    .get(guid)
                    .is_some_and(|record| record.listed == *listed)
            });
        }
        self.stale_reuse_entries = 0;
    }
    fn insert_listed(&mut self, guid: u64, mut r: ObjectRecord) {
        self.next_listed += 1;
        r.listed = self.next_listed;
        r.release_pending = false;
        self.live.insert(guid, r);
        self.listed_guids.take();
    }
    fn remove_listed(&mut self, guid: u64) -> ObjectRecord {
        let r = self.live.remove(&guid).expect("removing a live object");
        self.listed_guids.take();
        r
    }
    fn reactivate(&mut self, guid: u64, r: ObjectRecord, out: &mut Vec<ObjectNotice>) {
        self.insert_listed(guid, r);
        self.pass.reactivated.push(guid);
        out.push(ObjectNotice::Reactivated(guid));
    }
    fn defer_release(
        &mut self,
        guid: u64,
        play_holds: &mut dyn FnMut(u64, &ObjectRecord) -> bool,
    ) -> bool {
        let Some(r) = self.live.get_mut(&guid) else {
            return false;
        };
        r.play_hold = play_holds(guid, r);
        if r.holds > 0 || r.play_hold {
            r.release_pending = true;
            return true;
        }
        false
    }
    fn release_unheld(
        &mut self,
        guid: u64,
        out: &mut Vec<ObjectNotice>,
        before_deactivate: &mut dyn FnMut(&ObjectWorld, u64),
    ) {
        if !self.live.contains_key(&guid) {
            return;
        }
        before_deactivate(self, guid);
        let mut r = self.remove_listed(guid);
        r.release_pending = false;
        if let Some(handoff) = super::motion::MotionHandoff::take(guid, &mut r, self.motion_origin)
        {
            self.deactivated_motion.push(handoff);
        }
        r.motion.release();
        self.reuse
            .entry(type_id(r.fields.created_as()))
            .or_default()
            .push_back((guid, r.listed));
        debug_assert!(!self.released.contains_key(&guid));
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
                if let Some(old) = self.free_oldest_released(type_id(fields.created_as())) {
                    out.push(ObjectNotice::Destroyed(old));
                }
            }
            self.next_allocation += 1;
            let r = ObjectRecord {
                fields: fields.clone(),
                body,
                motion: Default::default(),
                listed: 0,
                allocation: self.next_allocation,
                holds: 0,
                play_hold: false,
                release_pending: false,
            };
            self.insert_listed(guid, r);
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
        self.apply_at_observed(event, now, world, &mut |_, _| {})
    }
    /// Observe each actual deactivate after its play-state hold gate and before
    /// removal. The old descriptor, pet and canonical pose are readable here;
    /// preceding removals in the same packet have already committed. The
    /// observer must not enter Lua or mutate this object world.
    pub fn apply_at_observed(
        &mut self,
        event: &SessionEvent,
        now: std::time::Instant,
        world: Option<&dyn super::motion::MotionWorld>,
        before_deactivate: &mut dyn FnMut(&ObjectWorld, u64),
    ) -> Option<Vec<ObjectNotice>> {
        self.apply_at_with_play_holds(
            event,
            now,
            world,
            &mut |_, r| r.play_hold,
            before_deactivate,
        )
    }

    /// During each release lookup, sample the model's current or pending
    /// one-shot at this packet's place, ahead of its animation drive.
    pub fn apply_at_with_play_holds(
        &mut self,
        event: &SessionEvent,
        now: std::time::Instant,
        world: Option<&dyn super::motion::MotionWorld>,
        play_holds: &mut dyn FnMut(u64, &ObjectRecord) -> bool,
        before_deactivate: &mut dyn FnMut(&ObjectWorld, u64),
    ) -> Option<Vec<ObjectNotice>> {
        let mut out = Vec::new();
        match event {
            SessionEvent::ActivePlayerCreate(guid) => {
                // The 1.12 create handler changes the active GUID only on a lookup miss.
                if self.self_guid != Some(*guid)
                    && !self.live.contains_key(guid)
                    && !self.released.contains_key(guid)
                {
                    self.self_guid = Some(*guid);
                    self.active_player = None;
                }
            }
            SessionEvent::ObjectCreate {
                guid,
                kind,
                display_id,
                position,
                orientation,
                fields,
                ..
            } => self.create(
                *guid,
                fields,
                ObjectBody::World {
                    kind: *kind,
                    display_id: *display_id,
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
                let me = self.self_guid;
                let ordinary = guids
                    .iter()
                    .copied()
                    .filter(|&g| !guid::first_pass(g) && Some(g) != me);
                let ahead = guids.iter().copied().filter(|&g| guid::first_pass(g));
                for guid in ordinary.chain(ahead) {
                    if !self.defer_release(guid, play_holds) {
                        self.release_unheld(guid, &mut out, before_deactivate);
                    }
                }
            }
            SessionEvent::ObjectDestroyed(guid) => {
                if self.take_released(*guid).is_some() {
                    out.push(ObjectNotice::Destroyed(*guid));
                } else if !self.defer_release(*guid, play_holds) && self.live.contains_key(guid) {
                    before_deactivate(self, *guid);
                    let mut record = self.remove_listed(*guid);
                    if let Some(handoff) =
                        super::motion::MotionHandoff::take(*guid, &mut record, self.motion_origin)
                    {
                        self.deactivated_motion.push(handoff);
                    }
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
                                let notify = Arc::new(NotifyContext {
                                    sent: match &block {
                                        NotifyBlock::Values(fields) => {
                                            Some(Arc::from(fields.clone()))
                                        }
                                        _ => None,
                                    },
                                    moved: Arc::from(moved.clone()),
                                });
                                // Changed ranges can begin at an unchanged visited
                                // dword. Values retain every original mask bit. A
                                // whole-descriptor visit need only reach the last
                                // moved dword: no changed watch begins after it.
                                let visits: Vec<u16> = match &block {
                                    NotifyBlock::Values(fields) => fields.clone(),
                                    _ => moved.last().map_or_else(Vec::new, |&(last, _, _)| {
                                        (0..=last).collect()
                                    }),
                                };
                                for index in visits {
                                    if let Some((old, new)) = notify.edge(index) {
                                        out.push(ObjectNotice::Field {
                                            guid,
                                            kind,
                                            index,
                                            old,
                                            new,
                                            bridged: !away.contains(&guid),
                                            notify: notify.clone(),
                                        });
                                    } else if !moved.is_empty() {
                                        out.push(ObjectNotice::FieldVisit {
                                            guid,
                                            kind,
                                            index,
                                            bridged: !away.contains(&guid),
                                            notify: notify.clone(),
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
mod visual_display_tests {
    use super::*;
    #[test]
    fn kept_preserves_only_the_committed_net_display_without_rewriting_wire_or_raw_fields() {
        let mut world = ObjectWorld::default();
        let create = SessionEvent::ObjectCreate {
            guid: 7,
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
            fields: ObjectFields::from_pairs(&[(2, 9), (22, 100), (131, 10)])
                .into_created(ObjectType::Unit),
        };
        world.apply(&create);
        world.apply(&SessionEvent::ObjectUpdateEnd);
        let allocation = world.object(7).unwrap().allocation;
        assert!(!world.commit_source_display(7, allocation + 1, Some(99)));
        assert!(world.commit_source_display(7, allocation, Some(11)));
        world.apply(&SessionEvent::ObjectValues {
            guid: 7,
            fields: ObjectFields::from_pairs(&[(131, 12)]),
        });
        world.apply(&SessionEvent::ObjectUpdateEnd);
        world.apply(&SessionEvent::ObjectsRemoved(vec![7]));
        let kept = world.released(7).unwrap();
        assert_eq!(kept.fields.unit_displayid(), Some(12));
        assert!(
            matches!(&kept.body,ObjectBody::World {display_id:Some(11),create,..}
            if matches!(create.as_ref(),SessionEvent::ObjectCreate {display_id:Some(10),..})),
            "only NetEntity metadata commits; the last descriptor and original wire create retain their own values"
        );
        world.apply(&SessionEvent::ObjectsNear(vec![7]));
        assert_eq!(world.object(7).unwrap().allocation, allocation);
        assert!(matches!(
            world.object(7).unwrap().body,
            ObjectBody::World {
                display_id: Some(11),
                ..
            }
        ));
        world.apply(&SessionEvent::ObjectDestroyed(7));
        world.apply(&create);
        assert!(!world.commit_source_display(7, allocation, Some(99)));
        assert!(matches!(
            world.object(7).unwrap().body,
            ObjectBody::World {
                display_id: Some(10),
                ..
            }
        ));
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

#[cfg(test)]
mod lifecycle_observer_tests {
    use super::*;

    fn create(world: &mut ObjectWorld, guid: u64, pet: Option<u64>) {
        let mut fields = vec![(2, 0x19), (22, 37)];
        if let Some(pet) = pet {
            fields.extend([(8, pet as u32), (9, (pet >> 32) as u32)]);
        }
        world.apply(&SessionEvent::ObjectCreate {
            guid,
            kind: EntityKind::Player,
            display_id: None,
            position: [12., -3., 7.],
            orientation: 0.,
            scale: 1.,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            fields: ObjectFields::from_pairs(&fields).into_created(ObjectType::Player),
        });
    }

    fn remove_with_play(
        world: &mut ObjectWorld,
        event: &SessionEvent,
        playing: bool,
    ) -> Vec<ObjectNotice> {
        world
            .apply_at_with_play_holds(
                event,
                std::time::Instant::now(),
                None,
                &mut |_, _| playing,
                &mut |_, _| assert!(!playing, "a held removal must not deactivate"),
            )
            .unwrap()
    }

    #[test]
    fn animation_and_counted_holds_release_only_after_both_finish() {
        for play_ends_first in [true, false] {
            let mut world = ObjectWorld::default();
            create(&mut world, 8, None);
            let allocation = world.object(8).unwrap().allocation;
            assert!(world.hold(8));
            assert!(
                remove_with_play(&mut world, &SessionEvent::ObjectDestroyed(8), true).is_empty()
            );
            assert!(world.object(8).unwrap().release_pending());
            let mut seen = Vec::new();
            let mut observe = |w: &ObjectWorld, guid| {
                seen.push((guid, w.object(guid).unwrap().allocation));
            };
            let released = if play_ends_first {
                assert!(
                    world
                        .release_after_play_observed(8, allocation, &mut observe)
                        .is_empty()
                );
                world.unhold_observed(8, &mut observe)
            } else {
                assert!(world.unhold_observed(8, &mut observe).is_empty());
                world.release_after_play_observed(8, allocation, &mut observe)
            };
            assert_eq!(released, [ObjectNotice::Released(8)]);
            assert_eq!(seen, [(8, allocation)]);
            assert_eq!(world.released(8).unwrap().allocation, allocation);
            assert!(!world.released(8).unwrap().release_pending());
            assert_eq!(
                world.apply(&SessionEvent::ObjectDestroyed(8)).unwrap(),
                [ObjectNotice::Destroyed(8)]
            );
        }
    }

    #[test]
    fn lookup_cancels_the_release_and_a_later_packet_resamples_the_play() {
        let mut world = ObjectWorld::default();
        create(&mut world, 8, None);
        let old = world.object(8).unwrap().allocation;
        let away = SessionEvent::ObjectsRemoved(vec![8]);
        assert!(remove_with_play(&mut world, &away, true).is_empty());
        world.apply(&SessionEvent::ObjectValues {
            guid: 8,
            fields: ObjectFields::from_pairs(&[(22, 15)]),
        });
        assert!(!world.object(8).unwrap().release_pending());
        assert!(
            world
                .release_after_play_observed(8, old, &mut |_, _| panic!())
                .is_empty()
        );
        assert_eq!(world.object(8).unwrap().fields.unit_health(), Some(15));

        // The second destroy sees the one-shot overwritten by an unplayable
        // request, even before the frame driver has polled its completion.
        assert!(remove_with_play(&mut world, &away, true).is_empty());
        assert_eq!(
            remove_with_play(&mut world, &SessionEvent::ObjectDestroyed(8), false),
            [ObjectNotice::Destroyed(8)]
        );
        create(&mut world, 8, None);
        let replacement = world.object(8).unwrap().allocation;
        assert_ne!(old, replacement);
        assert!(remove_with_play(&mut world, &away, true).is_empty());
        assert!(
            world
                .release_after_play_observed(8, old, &mut |_, _| panic!())
                .is_empty()
        );
        assert_eq!(
            world.release_after_play_observed(8, replacement, &mut |_, _| {}),
            [ObjectNotice::Released(8)]
        );
    }

    #[test]
    fn deactivate_reads_old_fields_but_preceding_removals_have_already_committed() {
        let (owner, pet) = (8, 9);
        let mut world = ObjectWorld::default();
        create(&mut world, owner, Some(pet));
        create(&mut world, pet, None);
        let mut seen = Vec::new();
        let mut observe = |objects: &ObjectWorld, guid| {
            let fields = &objects.object(guid).expect("before removal").fields;
            seen.push((guid, fields.unit_health(), objects.object(pet).is_some()));
        };
        let notices = world
            .apply_at_observed(
                &SessionEvent::ObjectsRemoved(vec![pet, owner]),
                std::time::Instant::now(),
                None,
                &mut observe,
            )
            .unwrap();
        assert_eq!(seen, [(pet, Some(37), true), (owner, Some(37), false)]);
        assert_eq!(
            notices,
            [ObjectNotice::Released(pet), ObjectNotice::Released(owner)]
        );
        assert!(world.object(owner).is_none());
        assert_eq!(
            world.released(owner).unwrap().fields.unit_pet_guid(),
            Some(pet)
        );
    }

    #[test]
    fn held_destroy_defers_deactivate_to_unhold_and_released_destroy_never_repeats_it() {
        let mut world = ObjectWorld::default();
        create(&mut world, 8, None);
        assert!(world.hold(8));
        let mut seen = Vec::new();
        let mut observe = |objects: &ObjectWorld, guid| {
            assert!(objects.object(guid).is_some());
            seen.push(guid);
        };
        assert!(
            world
                .apply_at_observed(
                    &SessionEvent::ObjectDestroyed(8),
                    std::time::Instant::now(),
                    None,
                    &mut observe
                )
                .unwrap()
                .is_empty()
        );
        assert!(world.object(8).is_some());
        assert_eq!(
            world.unhold_observed(8, &mut observe),
            [ObjectNotice::Released(8)]
        );
        assert_eq!(
            world
                .apply_at_observed(
                    &SessionEvent::ObjectDestroyed(8),
                    std::time::Instant::now(),
                    None,
                    &mut observe
                )
                .unwrap(),
            [ObjectNotice::Destroyed(8)]
        );
        assert!(
            world
                .apply_at_observed(
                    &SessionEvent::ObjectDestroyed(8),
                    std::time::Instant::now(),
                    None,
                    &mut observe
                )
                .unwrap()
                .is_empty()
        );
        assert_eq!(seen, [8]);

        create(&mut world, 9, None);
        let mut live_seen = Vec::new();
        let mut live_observe = |objects: &ObjectWorld, guid| {
            live_seen.push(objects.object(guid).unwrap().fields.unit_health());
        };
        assert_eq!(
            world
                .apply_at_observed(
                    &SessionEvent::ObjectDestroyed(9),
                    std::time::Instant::now(),
                    None,
                    &mut live_observe
                )
                .unwrap(),
            [ObjectNotice::Destroyed(9)]
        );
        assert_eq!(live_seen, [Some(37)]);
        assert!(world.object(9).is_none());
        assert!(world.released(9).is_none());
    }
}

#[cfg(test)]
mod notify_identity_tests {
    use super::*;

    fn create(world: &mut ObjectWorld, guid: u64, high_owner: u32) -> Vec<ObjectNotice> {
        world
            .apply(&SessionEvent::ObjectCreate {
                guid,
                kind: EntityKind::Unit,
                display_id: None,
                position: [0.; 3],
                orientation: 0.,
                scale: 1.,
                speeds: None,
                mover: None,
                transport_progress: None,
                transport: None,
                spline: None,
                fields: ObjectFields::from_pairs(&[(2, 9), (10, 0), (11, high_owner), (22, 37)])
                    .into_created(ObjectType::Unit),
            })
            .unwrap()
    }

    #[test]
    fn allocation_survives_relisting_but_never_reuses_a_destroyed_identity() {
        let mut world = ObjectWorld::default();
        world.begin(7);
        assert_eq!(create(&mut world, 8, 0), [ObjectNotice::Allocated(8)]);
        world.apply(&SessionEvent::ObjectUpdateEnd);
        let original = world.object(8).unwrap().allocation;
        let listed = world.object(8).unwrap().listed;
        assert!(create(&mut world, 8, 0).is_empty());
        assert_eq!(world.object(8).unwrap().allocation, original);
        world.apply(&SessionEvent::ObjectUpdateEnd);

        world.apply(&SessionEvent::ObjectsRemoved(vec![8]));
        assert_eq!(world.released(8).unwrap().allocation, original);
        world.apply(&SessionEvent::ObjectsNear(vec![8]));
        assert_eq!(world.object(8).unwrap().allocation, original);
        assert!(world.object(8).unwrap().listed > listed);
        world.apply(&SessionEvent::ObjectUpdateEnd);

        world.apply(&SessionEvent::ObjectDestroyed(8));
        create(&mut world, 8, 0);
        let recreated = world.object(8).unwrap().allocation;
        assert!(recreated > original);
        world.clear();
        create(&mut world, 8, 0);
        let after_clear = world.object(8).unwrap().allocation;
        assert!(after_clear > recreated);
        world.begin(7);
        create(&mut world, 8, 0);
        let after_begin = world.object(8).unwrap().allocation;
        assert!(after_begin > after_clear);
        world.world_load();
        create(&mut world, 8, 0);
        assert!(world.object(8).unwrap().allocation > after_begin);
    }

    #[test]
    fn reuse_fifo_retirement_does_not_give_a_new_guid_the_old_allocation() {
        let mut world = ObjectWorld::default();
        create(&mut world, 8, 0);
        world.apply(&SessionEvent::ObjectUpdateEnd);
        let old = world.object(8).unwrap().allocation;
        world.apply(&SessionEvent::ObjectsRemoved(vec![8]));
        assert_eq!(
            create(&mut world, 9, 0),
            [ObjectNotice::Destroyed(8), ObjectNotice::Allocated(9)]
        );
        let replacement = world.object(9).unwrap().allocation;
        assert!(replacement > old);
        assert!(world.released(8).is_none());
        create(&mut world, 8, 0);
        assert!(world.object(8).unwrap().allocation > replacement);
    }

    #[test]
    fn reuse_fifo_skips_destroyed_entries_and_relisted_guids_join_the_tail() {
        let mut world = ObjectWorld::default();
        for guid in 8..=12 {
            create(&mut world, guid, 0);
        }
        world.apply(&SessionEvent::ObjectUpdateEnd);
        let allocation = world.object(8).unwrap().allocation;
        world.apply(&SessionEvent::ObjectsRemoved((8..=12).collect()));

        assert_eq!(
            world.apply(&SessionEvent::ObjectDestroyed(10)).unwrap(),
            [ObjectNotice::Destroyed(10)]
        );
        assert_eq!(
            world.apply(&SessionEvent::ObjectsNear(vec![8])).unwrap(),
            [ObjectNotice::Reactivated(8)]
        );
        assert_eq!(world.object(8).unwrap().allocation, allocation);
        world.apply(&SessionEvent::ObjectUpdateEnd);
        world.apply(&SessionEvent::ObjectsRemoved(vec![8]));

        let item = SessionEvent::ItemCreate {
            guid: 100,
            container: false,
            fields: ObjectFields::default().into_created(ObjectType::Item),
        };
        assert_eq!(world.apply(&item).unwrap(), [ObjectNotice::Allocated(100)]);
        for (guid, evicted) in (13..).zip([9, 11, 12, 8]) {
            assert_eq!(
                create(&mut world, guid, 0),
                [
                    ObjectNotice::Destroyed(evicted),
                    ObjectNotice::Allocated(guid)
                ]
            );
        }
        assert_eq!(create(&mut world, 17, 0), [ObjectNotice::Allocated(17)]);
    }

    #[test]
    fn reuse_fifo_bounds_stale_entries_during_mass_destroy() {
        let mut world = ObjectWorld::default();
        for guid in 1..=1000 {
            create(&mut world, guid, 0);
        }
        world.apply(&SessionEvent::ObjectUpdateEnd);
        world.apply(&SessionEvent::ObjectsRemoved((1..=1000).collect()));
        for guid in (1..=1000).filter(|guid| guid % 10 != 0) {
            assert_eq!(
                world.apply(&SessionEvent::ObjectDestroyed(guid)).unwrap(),
                [ObjectNotice::Destroyed(guid)]
            );
        }
        let queue = &world.reuse[&type_id(Some(ObjectType::Unit))];
        assert!(queue.len() <= 2 * world.released.len() + REUSE_STALE_SLACK);
        for (guid, evicted) in (1001..).zip((10..=1000).step_by(10)) {
            assert_eq!(
                create(&mut world, guid, 0),
                [
                    ObjectNotice::Destroyed(evicted),
                    ObjectNotice::Allocated(guid)
                ]
            );
        }
        assert_eq!(create(&mut world, 1101, 0), [ObjectNotice::Allocated(1101)]);
    }

    #[test]
    fn notify_range_uses_original_visits_and_the_last_write_copy() {
        let mut world = ObjectWorld::default();
        create(&mut world, 8, 0);
        world.apply(&SessionEvent::ObjectUpdateEnd);
        world.apply(&SessionEvent::ObjectValues {
            guid: 8,
            fields: ObjectFields::from_pairs(&[(10, 0), (11, 1)]),
        });
        world.apply(&SessionEvent::ObjectValues {
            guid: 8,
            fields: ObjectFields::from_pairs(&[(11, 2)]),
        });
        let notices = world.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
        assert!(matches!(
            notices.first(),
            Some(ObjectNotice::FieldVisit { index: 10, .. })
        ));
        let anchors: Vec<_> = notices
            .iter()
            .filter_map(|notice| match notice {
                ObjectNotice::Field { index, notify, .. }
                | ObjectNotice::FieldVisit { index, notify, .. } => {
                    assert_eq!(notify.edge(10), None, "unchanged low word is not an edge");
                    assert_eq!(notify.edge(11), Some((1, 2)));
                    Some((*index, notify.first_changed_visit(10..14)))
                }
                _ => None,
            })
            .collect();
        assert_eq!(anchors, [(10, Some(10)), (11, Some(10)), (11, Some(11))]);
    }

    #[test]
    fn shown_create_visits_an_unchanged_low_word_before_the_changed_high_word() {
        let mut world = ObjectWorld::default();
        create(&mut world, 8, 0);
        world.apply(&SessionEvent::ObjectUpdateEnd);
        create(&mut world, 8, 1);
        let notices = world.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
        assert!(
            !notices
                .iter()
                .any(|n| matches!(n, ObjectNotice::CreateHook(_)))
        );
        let anchor = notices.iter().find_map(|n| match n {
            ObjectNotice::FieldVisit {
                index: 10, notify, ..
            } => Some(notify),
            _ => None,
        });
        let anchor = anchor.expect("all-fields create notify visits the low word");
        assert_eq!(anchor.first_changed_visit(10..14), Some(10));
        assert_eq!(anchor.edge(10), None);
        assert_eq!(anchor.edge(11), Some((0, 1)));
        assert_eq!(
            notices
                .iter()
                .filter(|n| matches!(n, ObjectNotice::Field { .. }))
                .count(),
            1,
            "visits never masquerade as changed descriptor values"
        );
    }
}
