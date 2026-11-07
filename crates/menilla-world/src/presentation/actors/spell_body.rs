//! A canonical unit's body CharProc result, separate from effect model lifetimes.
use crate::effects::client::Owner;
use crate::WorldView;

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
