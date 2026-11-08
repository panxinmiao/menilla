//! Actual contact-key blood models through the shared native CEffect renderer.
//! Natural $AHn selects a sound column, not a different visual model.
use super::spell_fx::SpellFxBindings;
use crate::client::{
    NativeSession,
    combat_fx_input::{MeleeReceipt, ViolenceLevel},
    spell_fx_input::PresentationDebt,
};
use menilla_assets::spell_visual::{EffectBinding, KitDefinition, SpellVisualStage as Stage};
use menilla_world::{
    WorldView,
    effects::{
        blood::{BloodRequest, resolve_with_catalog},
        client::{Class, Command},
    },
};
use myth::prelude::Engine;

/// These independent source consumers remain explicit until their real owners
/// bind them. Playing a blood M2 cannot silently claim sound or floated text.
#[derive(Clone, Debug)]
pub(super) enum CombatFxBoundary {
    FloatingText(MeleeReceipt),
    MeleeSound(MeleeReceipt),
}
#[derive(Default)]
pub(super) struct CombatFxBindings {
    pending: Vec<MeleeReceipt>,
    next_frame: Vec<MeleeReceipt>,
    boundaries: Vec<CombatFxBoundary>,
    queued_blood: u64,
    no_visual: u64,
    violence: ViolenceLevel,
}
impl CombatFxBindings {
    pub(super) fn cvar(
        &mut self,
        change: &crate::client::cvars::CvarChanged,
        session: &NativeSession,
    ) -> bool {
        self.violence
            .changed(change, session.melee_violence_locale())
    }
    pub(super) fn clear(&mut self) {
        self.pending.clear();
        self.next_frame.clear();
        self.boundaries.clear();
    }
    /// Source blood_spurts precedes this frame's fire_anim_events/impact
    /// router. Last frame's marker messages are ready when that walk starts.
    pub(super) fn begin_frame(&mut self) {
        self.pending.append(&mut self.next_frame);
    }
    pub(super) fn action(&mut self, debt: &PresentationDebt) -> bool {
        self.queue(debt, false)
    }
    pub(super) fn render_action(&mut self, debt: &PresentationDebt) -> bool {
        self.queue(debt, true)
    }
    fn queue(&mut self, debt: &PresentationDebt, after_blood_walk: bool) -> bool {
        let Some(receipt) = MeleeReceipt::capture(debt) else {
            return false;
        };
        // Text and sound are independent SwingImpact readers; deferring the
        // blood walk must not move those tails to the following frame.
        self.boundaries
            .push(CombatFxBoundary::FloatingText(receipt.clone()));
        if !receipt.text_only {
            self.boundaries
                .push(CombatFxBoundary::MeleeSound(receipt.clone()));
        }
        if after_blood_walk {
            self.next_frame.push(receipt);
        } else {
            self.pending.push(receipt);
        }
        true
    }
    /// After the actual actor animation/contact-key drains, before the one
    /// shared FX frame/HDR composition. No receive-time hit or damage is made.
    pub(super) fn prepare(
        &mut self,
        engine: &Engine,
        world: &WorldView,
        session: &NativeSession,
        fx: &mut SpellFxBindings,
    ) -> Vec<CombatFxBoundary> {
        let boundaries = std::mem::take(&mut self.boundaries);
        for receipt in std::mem::take(&mut self.pending) {
            let Some(input) = session.melee_blood_input(&receipt) else {
                self.no_visual += 1;
                continue;
            };
            let (Some(blood), Some(visuals)) = (
                session.catalogs.blood.as_ref(),
                session.catalogs.spell_visuals.as_ref(),
            ) else {
                self.no_visual += 1;
                continue;
            };
            let Some(victim) = world.client_actor_world_frame(engine, input.victim.guid) else {
                self.no_visual += 1;
                continue;
            };
            let (_, rotation, position) = victim.to_scale_rotation_translation();
            let attacker = input
                .attacker
                .and_then(|a| world.client_actor_world_frame(engine, a.guid))
                .map(|m| m.translation.into());
            let request = BloodRequest {
                victim: input.victim.guid,
                display: input.display,
                victim_position: position,
                victim_rotation: rotation,
                attacker_position: attacker,
                damage: receipt.swing.damage as f32,
                connected: true,
                crushing: receipt.swing.hit_info & 0x2000 != 0,
            };
            let Some(play) = resolve_with_catalog(
                blood,
                &session.catalogs.creatures,
                visuals,
                self.violence.0,
                request,
            ) else {
                self.no_visual += 1;
                continue;
            };
            // A direct AddEffect slot, never a fabricated spell/kit. A new spurt
            // replaces the same (record,tag) slot through the shared CEffect law.
            fx.queue(Command::Kit {
                owner: input.victim.unbound(),
                spell: 0,
                persistent: false,
                class: Class::Hold,
                follow_root: false,
                at: None,
                kit: KitDefinition {
                    stage: Stage::Impact,
                    id: 0,
                    animation_id: None,
                    sound: None,
                    shake: None,
                    effects: vec![EffectBinding {
                        stage: Stage::Impact,
                        attachment: play.attachment,
                        effect_id: play.effect.effect_id,
                        path: play.effect.path,
                    }],
                    char_proc_slots: [None; benilla_formats::KIT_CHAR_PROCS],
                },
            });
            self.queued_blood += 1;
        }
        boundaries
    }
    pub(super) fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"pending":self.pending.len(),"next_frame":self.next_frame.len(),"queued_blood":self.queued_blood,
            "source_gated_or_unavailable":self.no_visual,"unbound":["floating combat text","natural/weapon impact sound"]})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::messages::AttackerState;
    fn impact(damage: u32) -> PresentationDebt {
        PresentationDebt::MeleeImpact {
            swing: AttackerState {
                attacker: 7,
                victim: 8,
                hit_info: 2,
                damage,
                victim_state: 1,
                school: 0,
                blocked: 0,
                absorb: 0,
                resist: 0,
                melee_spell_id: 0,
            },
            text_only: false,
            natural: None,
            attacker_allocation: Some(1),
            victim_allocation: Some(2),
        }
    }
    #[test]
    fn original_packet_and_late_marker_enter_different_actual_blood_walks() {
        let mut fx = CombatFxBindings::default();
        fx.begin_frame();
        assert!(fx.action(&impact(11)));
        assert!(fx.render_action(&impact(22)));
        assert_eq!(
            fx.pending
                .iter()
                .map(|r| r.swing.damage)
                .collect::<Vec<_>>(),
            [11]
        );
        assert_eq!(
            fx.next_frame
                .iter()
                .map(|r| r.swing.damage)
                .collect::<Vec<_>>(),
            [22]
        );
        assert_eq!(
            fx.boundaries.len(),
            4,
            "both text/sound tails are still this frame's original consequences"
        );
        // This is the actual queue prepare consumes, not an inferred counter.
        let now = std::mem::take(&mut fx.pending);
        assert_eq!(now[0].swing.damage, 11);
        fx.begin_frame();
        assert_eq!(fx.pending[0].swing.damage, 22);
        assert!(fx.next_frame.is_empty());
        fx.clear();
        assert!(fx.pending.is_empty() && fx.boundaries.is_empty());
    }
}
