//! A canonical unit's body CharProc result, separate from effect model lifetimes.
use crate::WorldView;
use crate::effects::client::Owner;

#[derive(Clone, Copy, Debug)]
pub struct SpellBodyFrame {
    pub owner: Owner,
    pub alpha: f32,
    pub author_alpha: bool,
    pub tint: Option<[u8; 3]>,
    pub animation_pin: Option<u16>,
    pub animation_rate: Option<f32>,
    pub recompute: Option<u16>,
}

impl SpellBodyFrame {
    /// The source driver reads one head-pin/rate verdict. Proc-11's presence
    /// also refuses wound flinches, including a nonzero rate the clock ignores.
    pub fn apply_combat(&self, combat: &mut super::ActorCombatFrame) {
        combat.aura_pin = self.animation_pin;
        combat.aura_rate = self.animation_rate;
        combat.aura_recompute = self.recompute.or(combat.aura_recompute);
        for request in &mut combat.requests {
            if let menilla_assets::source_creature_animation::Request::Wound(wound) = request {
                wound.proc11_rate_node = self.animation_rate.is_some();
            }
        }
    }
}

impl WorldView {
    /// Exact source Entity metadata, including its old fading incarnation.
    /// The existing PartGate writer remains the sole material publisher.
    pub fn apply_client_spell_entity_body_frame(
        &mut self,
        entity: myth::prelude::NodeHandle,
        frame: &SpellBodyFrame,
    ) {
        let Some(root) = self.actor_entity(entity).and_then(|actor| actor.root) else {
            return;
        };
        self.rooms.set_actor_body_visual(
            root,
            frame.author_alpha.then_some(frame.alpha),
            frame.tint,
        );
    }
    /// Save one source head-pin/rate verdict for the actual retired driver.
    /// No driver tick or aura lifetime is created by this bridge.
    pub fn set_client_actor_entity_aura(
        &mut self,
        entity: myth::prelude::NodeHandle,
        pin: Option<u16>,
        rate: Option<f32>,
        recompute: Option<u16>,
    ) -> bool {
        let Some(actor) = self.actor_entity_mut(entity) else {
            return false;
        };
        if actor.driver.is_none() {
            return false;
        }
        actor.entity_intents.aura = Some((pin, rate, recompute));
        true
    }
    /// Before the ordinary world publication/one engine animation step. The
    /// standing PartGate writer composes this with source batch alpha/light.
    pub fn apply_client_spell_body_frames(&mut self, frames: &[SpellBodyFrame]) {
        for frame in frames {
            let Some(root) = self.client_actor_root(frame.owner.guid) else {
                continue;
            };
            self.rooms.set_actor_body_visual(
                root,
                frame.author_alpha.then_some(frame.alpha),
                frame.tint,
            );
        }
    }
}
