//! Pinned631 body CharProc/pin presentation over canonical units and one aura watcher.
use super::{
    NativeSession,
    auras::visual::{self, AuraNodes},
    host::SharedState,
};
use benilla_formats::{CharProc, CreatureCatalog};
use menilla_session::world::ObjectWorld;
use menilla_world::{effects::client::Owner, presentation::actors::SpellBodyFrame};
use std::collections::{BTreeMap, BTreeSet};

struct UnitBody {
    nodes: AuraNodes,
    spells: BTreeSet<u32>,
    pins: Vec<(u32, u16)>,
    recompute: Option<u16>,
    authoring: bool,
}
impl UnitBody {
    fn new(base: f32, now: f32) -> Self {
        let mut nodes = AuraNodes::new(1.);
        // Source refresh_base_alpha starts a translucent display at opaque.
        nodes.refresh_base(base, now);
        Self {
            nodes,
            spells: Default::default(),
            pins: Vec::new(),
            recompute: None,
            authoring: false,
        }
    }
    fn frame(&mut self, owner: Owner, base: f32, now: f32) -> SpellBodyFrame {
        self.nodes.refresh_base(base, now);
        let alpha = self.nodes.tick(now);
        let translucent = self.nodes.translucent();
        let author_alpha = translucent || self.authoring;
        self.authoring = translucent;
        SpellBodyFrame {
            owner,
            alpha,
            author_alpha,
            tint: self.nodes.head_tint(),
            animation_pin: self.pins.first().map(|(_, id)| *id),
            animation_rate: self.nodes.head_anim_rate(),
            recompute: self.recompute.take(),
        }
    }
}
pub(crate) struct SpellBodyState<K: Ord = Owner> {
    units: BTreeMap<K, UnitBody>,
}
impl<K: Ord> Default for SpellBodyState<K> {
    fn default() -> Self {
        Self {
            units: BTreeMap::new(),
        }
    }
}
impl<K: Ord> SpellBodyState<K> {
    pub(crate) fn begin(
        &mut self,
        owner: K,
        spell: u32,
        procs: &[CharProc],
        animation: Option<u16>,
        base: f32,
        now: f32,
    ) {
        let unit = self
            .units
            .entry(owner)
            .or_insert_with(|| UnitBody::new(base, now));
        // A display rebuild republishes the model, never rearms logical nodes
        // or changes their head order while the same spell remains occupied.
        if !unit.spells.insert(spell) {
            return;
        }
        let nodes = procs
            .iter()
            .copied()
            .filter_map(visual::node_for)
            .collect::<Vec<_>>();
        if !nodes.is_empty() {
            visual::install(&mut unit.nodes, spell, &nodes, now);
        }
        if let Some(id) = animation {
            unit.recompute = Some(id); // Stand(0) recomputes but does not pin.
            if id > 0 {
                unit.pins.insert(0, (spell, id));
            }
        }
    }
    pub(crate) fn reap(&mut self, owner: K, spell: u32, now: f32) {
        if let Some(unit) = self.units.get_mut(&owner) {
            unit.spells.remove(&spell);
            unit.pins.retain(|(held, _)| *held != spell);
            visual::reap(&mut unit.nodes, spell, now);
        }
    }
    pub(crate) fn retain(&mut self, mut live: impl FnMut(&K) -> bool) {
        self.units.retain(|owner, _| live(owner));
    }
    pub(crate) fn frame_for(
        &mut self,
        key: K,
        owner: Owner,
        base: f32,
        now: f32,
    ) -> SpellBodyFrame {
        self.units
            .entry(key)
            .or_insert_with(|| UnitBody::new(base, now))
            .frame(owner, base, now)
    }
    pub(crate) fn clear(&mut self) {
        self.units.clear();
    }
}
impl SpellBodyState<Owner> {
    fn frames(
        &mut self,
        objects: &ObjectWorld,
        catalog: &CreatureCatalog,
        now: f32,
    ) -> Vec<SpellBodyFrame> {
        self.units.retain(|owner, _| {
            objects
                .object(owner.guid)
                .is_some_and(|r| r.allocation == owner.allocation && r.is_unit())
        });
        let mut units = objects
            .objects()
            .filter(|(_, r)| r.is_unit())
            .collect::<Vec<_>>();
        units.sort_by_key(|(_, r)| r.listed);
        units
            .into_iter()
            .map(|(guid, r)| {
                let owner = Owner {
                    guid,
                    allocation: r.allocation,
                };
                let base = r
                    .fields
                    .unit_displayid()
                    .and_then(|id| u32::try_from(id).ok())
                    .and_then(|id| catalog.display_base_alpha(id))
                    .unwrap_or(1.);
                self.units
                    .entry(owner)
                    .or_insert_with(|| UnitBody::new(base, now))
                    .frame(owner, base, now)
            })
            .collect()
    }
}

impl NativeSession {
    /// Move an installed fixture's one canonical descriptor owner into the
    /// actual session; no copied descriptors or fabricated Lua getter.
    #[cfg(test)]
    pub(crate) fn adopt_spell_body_fixture_objects(&self, objects: ObjectWorld) {
        self.shared.borrow_mut().objects = objects;
    }
    #[cfg(test)]
    pub(crate) fn spell_body_fixture_event(&self, event: &benilla_protocol::SessionEvent) {
        self.shared.borrow_mut().objects.apply(event).unwrap();
    }
    pub(crate) fn clear_spell_body(&self) {
        self.shared.borrow_mut().spell_body.clear();
    }
    pub(crate) fn spell_body_begin(
        &self,
        owner: Owner,
        spell: u32,
        procs: &[CharProc],
        animation: Option<u16>,
        now: f32,
    ) {
        let mut s = self.shared.borrow_mut();
        let Some(record) = s
            .objects
            .object(owner.guid)
            .filter(|r| r.allocation == owner.allocation && r.is_unit())
        else {
            return;
        };
        let base = record
            .fields
            .unit_displayid()
            .and_then(|id| u32::try_from(id).ok())
            .and_then(|id| self.catalogs.creatures.display_base_alpha(id))
            .unwrap_or(1.);
        s.spell_body
            .begin(owner, spell, procs, animation, base, now);
    }
    pub(crate) fn spell_body_reap(&self, owner: Owner, spell: u32, now: f32) {
        self.shared.borrow_mut().spell_body.reap(owner, spell, now);
    }
    pub(crate) fn spell_body_release(&self, owner: Owner) {
        self.shared.borrow_mut().spell_body.units.remove(&owner);
    }
    /// Before actor_combat_frame/driver.sync, exactly once per source frame.
    /// Merge these pin/rate/recompute fields into that one ActorCombatFrame;
    /// apply_client_spell_body_frames feeds the separate standing material law.
    pub(crate) fn spell_body_frames(&self, now: f32) -> Vec<SpellBodyFrame> {
        let mut s = self.shared.borrow_mut();
        let SharedState {
            objects,
            spell_body,
            ..
        } = &mut *s;
        spell_body.frames(objects, &self.catalogs.creatures, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const OWNER: Owner = Owner {
        guid: 7,
        allocation: 1,
    };
    fn proc(ty: i32, value: f32) -> CharProc {
        CharProc {
            ty,
            params: [value, 0., 0., 0.],
        }
    }
    #[test]
    fn actual_same_allocation_entities_tick_independent_source_nodes_without_rearming_old_fade() {
        let mut scene = myth::prelude::Scene::new();
        let old = OWNER.at_entity(scene.create_node());
        let new = OWNER.at_entity(scene.create_node());
        let mut state = SpellBodyState::default();
        state.begin(
            old,
            118,
            &[proc(14, 0.4), proc(1, 0x8cb9fd as f32), proc(11, 0.)],
            Some(5),
            1.,
            0.,
        );
        let old_frame = state.frame_for(old, OWNER, 1., 0.5);
        let new_frame = state.frame_for(new, OWNER, 1., 0.5);
        assert!(old_frame.alpha < 1.);
        assert_eq!(old_frame.tint, Some([0x8c, 0xb9, 0xfd]));
        assert_eq!(old_frame.animation_rate, Some(0.));
        assert_eq!(old_frame.animation_pin, Some(5));
        assert_eq!(new_frame.alpha, 1.);
        assert_eq!(new_frame.tint, None);
        assert_eq!(new_frame.animation_rate, None);
        // The old actual Entity survives packet release; ticking it keeps the
        // existing ramp's source start instead of installing fresh nodes.
        assert!((state.frame_for(old, OWNER, 1., 1.).alpha - 0.4).abs() < 0.0001);
        state.retain(|owner| *owner == new);
        assert_eq!(state.frame_for(new, OWNER, 1., 1.).alpha, 1.);
    }
    #[test]
    fn batched_procs_keep_alpha_tint_freeze_and_refresh_does_not_restart_the_fade() {
        let mut state = SpellBodyState::default();
        let procs = [proc(14, 0.4), proc(1, 0x8cb9fd as f32), proc(11, 0.)];
        state.begin(OWNER, 8326, &procs, Some(14), 1., 0.);
        let a = state.units.get_mut(&OWNER).unwrap().frame(OWNER, 1., 0.5);
        assert!((a.alpha - 0.925).abs() < 1e-6);
        assert_eq!(a.tint, Some([0x8c, 0xb9, 0xfd]));
        assert_eq!(a.animation_rate, Some(0.));
        assert_eq!(a.animation_pin, Some(14));
        state.begin(OWNER, 8326, &procs, Some(14), 1., 0.5);
        let b = state.units.get_mut(&OWNER).unwrap().frame(OWNER, 1., 1.);
        assert!((b.alpha - 0.4).abs() < 1e-6);
        assert_eq!(
            b.recompute, None,
            "a refresh/rebuild is not a new stage-2 recompute"
        );
        state.reap(OWNER, 8326, 1.);
        let c = state.units.get_mut(&OWNER).unwrap().frame(OWNER, 1., 2.);
        assert_eq!(c.alpha, 1.);
        assert!(
            c.author_alpha,
            "settled opaque gets one final release write"
        );
        assert_eq!(c.animation_pin, None);
        assert_eq!(c.animation_rate, None);
        assert!(
            !state
                .units
                .get_mut(&OWNER)
                .unwrap()
                .frame(OWNER, 1., 2.1)
                .author_alpha
        );
    }
    #[test]
    fn head_nodes_are_not_multiplied_and_reaping_an_older_spell_spares_the_new_pin() {
        let mut state = SpellBodyState::default();
        state.begin(OWNER, 1, &[proc(14, 0.5)], Some(14), 1., 0.);
        state.begin(OWNER, 2, &[proc(14, 0.8)], Some(42), 1., 0.);
        state.reap(OWNER, 1, 0.);
        let frame = state.units.get_mut(&OWNER).unwrap().frame(OWNER, 1., 1.);
        assert!((frame.alpha - 0.8).abs() < 1e-6);
        assert_eq!(frame.animation_pin, Some(42));
        assert_eq!(frame.recompute, Some(42));
    }
    #[test]
    fn canonical_destroy_and_recreate_of_one_guid_cannot_inherit_body_nodes() {
        use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};
        let mut objects = ObjectWorld::default();
        objects.begin(7);
        let create = || SessionEvent::ObjectCreate {
            guid: 7,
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
            fields: ObjectFields::from_pairs(&[(2, 9), (22, 100)]),
        };
        objects.apply(&create()).unwrap();
        objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
        let old = Owner {
            guid: 7,
            allocation: objects.object(7).unwrap().allocation,
        };
        let mut state = SpellBodyState::default();
        state.begin(old, 1, &[proc(14, 0.5), proc(11, 0.)], Some(14), 1., 0.);
        let old_frame = state
            .frames(&objects, &CreatureCatalog::default(), 0.5)
            .remove(0);
        assert!(old_frame.alpha < 1.);
        assert_eq!(old_frame.animation_rate, Some(0.));
        objects.apply(&SessionEvent::ObjectDestroyed(7)).unwrap();
        objects.apply(&create()).unwrap();
        objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
        let new = state
            .frames(&objects, &CreatureCatalog::default(), 0.6)
            .remove(0);
        assert_ne!(new.owner.allocation, old.allocation);
        assert_eq!(new.alpha, 1.);
        assert_eq!(new.tint, None);
        assert_eq!(new.animation_rate, None);
        assert_eq!(new.animation_pin, None);
    }
}
