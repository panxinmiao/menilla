//! Pinned631 body CharProc/pin presentation over canonical units and one aura watcher.
use super::auras::visual::{self, AuraNodes};
#[cfg(test)]
use super::NativeSession;
use benilla_formats::CharProc;
#[cfg(test)]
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
pub(crate) struct SpellBodyState<K: Ord> {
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
#[cfg(test)]
impl NativeSession {
    /// Move an installed fixture's one canonical descriptor owner into the
    /// actual session; no copied descriptors or fabricated Lua getter.
    pub(crate) fn adopt_spell_body_fixture_objects(&self, objects: ObjectWorld) {
        self.shared.borrow_mut().objects = objects;
    }
    pub(crate) fn spell_body_fixture_event(&self, event: &benilla_protocol::SessionEvent) {
        self.shared.borrow_mut().objects.apply(event).unwrap();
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
        let old_frame = state.frame_for(old, old, 1., 0.5);
        assert!(old_frame.alpha < 1.);
        assert_eq!(old_frame.animation_rate, Some(0.));
        objects.apply(&SessionEvent::ObjectDestroyed(7)).unwrap();
        objects.apply(&create()).unwrap();
        objects.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
        state.retain(|owner| {
            objects
                .object(owner.guid)
                .is_some_and(|record| record.allocation == owner.allocation)
        });
        assert!(!state.units.contains_key(&old));
        let owner = Owner {
            guid: 7,
            allocation: objects.object(7).unwrap().allocation,
        };
        let new = state.frame_for(owner, owner, 1., 0.6);
        assert_ne!(new.owner.allocation, old.allocation);
        assert_eq!(new.alpha, 1.);
        assert_eq!(new.tint, None);
        assert_eq!(new.animation_rate, None);
        assert_eq!(new.animation_pin, None);
    }
}
