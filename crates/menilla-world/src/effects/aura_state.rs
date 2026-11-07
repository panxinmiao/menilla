//! Fixed benilla `arm_aura_state_fx` occupied-slot watch, independent of model instances.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! The host calls this AFTER cast/impact routing and supplies actual ordered occupancy.
use menilla_assets::{
    source_auras::StateKit,
    spell_visual::{SpellVisualDefinition, SpellVisualStage},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuraKey<K> {
    pub owner: K,
    pub spell_id: u32,
}

/// The source's nonempty-state test. Reuse the body-node decoder; an unrelated
/// CharProc or shake alone is not an aura state (`spell_visual.rs:arm_aura_state_fx`).
#[derive(Clone, Copy, Debug, Default)]
pub struct AuraDefinition {
    pub effects: bool,
    pub body: StateKit,
    pub sound: bool,
}
impl AuraDefinition {
    pub fn from_spell(definition: &SpellVisualDefinition) -> Option<Self> {
        let kit = definition.kit(SpellVisualStage::State)?;
        Some(Self {
            effects: !kit.effects.is_empty(),
            body: StateKit::from_definition(kit),
            sound: kit.sound.is_some(),
        })
    }
    fn armable(self) -> bool {
        self.effects
            || self.body.nodes.iter().any(Option::is_some)
            || self.sound
            || self.body.anim_id.is_some()
    }
}
#[derive(Clone, Copy, Debug)]
pub struct AuraFact<K> {
    pub key: AuraKey<K>,
    pub definition: Option<AuraDefinition>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuraEvent<K> {
    Reap(AuraKey<K>),
    Begin(AuraKey<K>),
}

/// The armed registry outlives a replaced, culled or budget-refused model. Only
/// actual occupancy removal permits another Begin. Unknown/empty kits remain
/// unarmed, so later client-data arrival may arm an already occupied spell.
#[derive(Debug)]
pub struct AuraState<K> {
    armed: Vec<AuraKey<K>>,
}
impl<K> Default for AuraState<K> {
    fn default() -> Self {
        Self { armed: Vec::new() }
    }
}
impl<K: Clone + PartialEq> AuraState<K> {
    pub fn clear(&mut self) {
        self.armed.clear();
    }
    pub fn is_empty(&self) -> bool {
        self.armed.is_empty()
    }
    pub fn keys(&self) -> impl Iterator<Item = &AuraKey<K>> {
        self.armed.iter()
    }
    /// Source owner teardown discards the occupied-slot registry with it.
    pub fn forget_where(&mut self, mut removed: impl FnMut(&K) -> bool) {
        self.armed.retain(|key| !removed(&key.owner));
    }
    pub fn contains(&self, key: &AuraKey<K>) -> bool {
        self.armed.contains(key)
    }
    pub fn sync(&mut self, facts: impl IntoIterator<Item = AuraFact<K>>) -> Vec<AuraEvent<K>> {
        let mut current: Vec<AuraFact<K>> = Vec::new();
        for fact in facts {
            if !current.iter().any(|a| a.key == fact.key) {
                current.push(fact);
            }
        }
        let mut events = Vec::new();
        for key in &self.armed {
            if !current.iter().any(|a| a.key == *key) {
                events.push(AuraEvent::Reap(key.clone()));
            }
        }
        let mut next = Vec::with_capacity(current.len());
        for fact in current {
            if self.armed.contains(&fact.key) {
                next.push(fact.key);
            } else if fact.definition.is_some_and(AuraDefinition::armable) {
                events.push(AuraEvent::Begin(fact.key.clone()));
                next.push(fact.key);
            }
        }
        self.armed = next;
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fact(spell: u32) -> AuraFact<u64> {
        AuraFact {
            key: AuraKey {
                owner: 7,
                spell_id: spell,
            },
            definition: Some(AuraDefinition {
                effects: true,
                ..Default::default()
            }),
        }
    }
    #[test]
    fn occupied_refresh_and_replaced_models_do_not_rearm_but_real_removal_does() {
        let mut state = AuraState::default();
        let a = fact(10);
        let b = fact(20);
        assert_eq!(
            state.sync([a, a, b]),
            [AuraEvent::Begin(a.key), AuraEvent::Begin(b.key)]
        );
        assert!(state.sync([a, b]).is_empty()); // Model replacement owns no registry mutation.
        assert_eq!(
            state.sync([b, fact(30)]),
            [AuraEvent::Reap(a.key), AuraEvent::Begin(fact(30).key)]
        );
        assert_eq!(
            state.sync([a, b]),
            [AuraEvent::Reap(fact(30).key), AuraEvent::Begin(a.key)]
        );
    }
    #[test]
    fn source_empty_state_gate_and_late_definition_keep_stand_and_body_only_states() {
        let mut state = AuraState::default();
        let mut a = fact(10);
        a.definition = None;
        assert!(state.sync([a]).is_empty());
        a.definition = Some(AuraDefinition::default());
        assert!(state.sync([a]).is_empty());
        a.definition.as_mut().unwrap().body.anim_id = Some(0);
        assert_eq!(state.sync([a]), [AuraEvent::Begin(a.key)]); // Stand is authored, not missing.
        let mut b = fact(20);
        b.definition = Some(AuraDefinition {
            body: StateKit {
                nodes: [
                    Some(menilla_assets::source_auras::AuraNode::Alpha(0.5)),
                    None,
                    None,
                    None,
                ],
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(state.sync([a, b]), [AuraEvent::Begin(b.key)]);
    }
}
