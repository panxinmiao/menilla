//! Actual contact-key blood models through the shared native CEffect renderer.
//! Natural $AHn selects a sound column, not a different visual model.
use super::spell_fx::SpellFxBindings;
use crate::client::{
    NativeSession,
    combat_fx_input::{MeleeReceipt, ViolenceLevel},
    spell_fx_input::PresentationDebt,
};
use menilla_assets::spell_visual::{EffectBinding, SpellVisualStage as Stage};
use menilla_world::{
    WorldView,
    effects::{
        blood::{BloodRequest, resolve_with_catalog},
        client::Command,
    },
};
use myth::prelude::Engine;

#[cfg(test)]
#[path = "combat_fx/installed_world.rs"]
pub(super) mod installed_world;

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
    reactions: Vec<(
        menilla_world::effects::client::RenderOwner,
        menilla_assets::source_creature_animation::Request,
    )>,
    next_reactions: Vec<(
        menilla_world::effects::client::RenderOwner,
        menilla_assets::source_creature_animation::Request,
    )>,
    boundaries: Vec<CombatFxBoundary>,
    queued_blood: u64,
    no_visual: u64,
    violence: ViolenceLevel,
    #[cfg(test)]
    applied_reactions: Vec<(
        menilla_world::effects::client::RenderOwner,
        menilla_assets::source_creature_animation::Request,
    )>,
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
        self.reactions.clear();
        self.next_reactions.clear();
        self.boundaries.clear();
        #[cfg(test)]
        self.applied_reactions.clear();
    }
    /// Source blood_spurts precedes this frame's fire_anim_events/impact
    /// router. Last frame's marker messages are ready when that walk starts.
    pub(super) fn begin_frame(&mut self) {
        self.pending.append(&mut self.next_frame);
        self.reactions.append(&mut self.next_reactions);
    }
    pub(super) fn action(&mut self, debt: &PresentationDebt) -> bool {
        self.queue(debt, false)
    }
    pub(super) fn render_action(&mut self, debt: &PresentationDebt) -> bool {
        self.queue(debt, true)
    }
    fn queue(&mut self, debt: &PresentationDebt, after_blood_walk: bool) -> bool {
        use menilla_assets::source_creature_animation::{Request, WoundEdge, WoundRequest};
        let reactions = if after_blood_walk {
            &mut self.next_reactions
        } else {
            &mut self.reactions
        };
        match debt {
            PresentationDebt::Defense {
                victim,
                victim_state,
            } => {
                reactions.push((
                    *victim,
                    Request::Defense {
                        victim_state: *victim_state,
                        no_wound_anim: false,
                    },
                ));
                return true;
            }
            PresentationDebt::SwingSlowdown { attacker } => {
                reactions.push((*attacker, Request::SwingSlowdown));
                return true;
            }
            _ => {}
        }
        let Some(receipt) = MeleeReceipt::capture(debt) else {
            return false;
        };
        if !receipt.text_only && receipt.swing.hit_info & 2 != 0 {
            if let Some(victim) = receipt.victim {
                reactions.push((
                    victim,
                    Request::Wound(WoundRequest {
                        edge: WoundEdge::Melee(receipt.swing.hit_info),
                        no_wound_anim: false,
                        proc11_rate_node: false,
                    }),
                ));
            }
        }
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
    /// SwingImpact/Defense/Slow readers precede the one real driver pass.
    /// Marker-produced messages are handed over by begin_frame, never applied
    /// to a newly reactivated GUID or to an extra driver tick.
    pub(super) fn prepare_driver(
        &mut self,
        engine: &Engine,
        world: &mut WorldView,
        session: &NativeSession,
        fx: &mut SpellFxBindings,
    ) {
        self.prepare_blood(engine, world, session, fx);
        use menilla_assets::source_creature_animation::Request;
        for (owner, mut request) in std::mem::take(&mut self.reactions) {
            let no_wound = {
                let objects = session.objects();
                let Some(fields) =
                    crate::client::combat_fx_input::melee_fields(&objects, Some(world), owner)
                else {
                    continue;
                };
                session.spell_fx_no_wound_anim(fields.object_entry())
            };
            match &mut request {
                Request::Wound(wound) => wound.no_wound_anim = no_wound,
                Request::Defense { no_wound_anim, .. } => *no_wound_anim = no_wound,
                _ => {}
            }
            let accepted = match owner.entity {
                Some(entity)
                    if world.client_actor_entity_for_owner(owner.logical()) != Some(entity) =>
                {
                    world.queue_client_actor_entity_request(entity, request)
                }
                _ => session.actor_melee_request(owner.logical(), request),
            };
            #[cfg(test)]
            if accepted {
                self.applied_reactions.push((owner, request));
            }
            #[cfg(not(test))]
            let _ = accepted;
        }
    }
    /// After the actual actor animation/contact-key drains, before the one
    /// shared FX frame/HDR composition. No receive-time hit or damage is made.
    pub(super) fn prepare(
        &mut self,
        _engine: &Engine,
        _world: &WorldView,
        _session: &NativeSession,
        _fx: &mut SpellFxBindings,
    ) -> Vec<CombatFxBoundary> {
        let boundaries = std::mem::take(&mut self.boundaries);
        boundaries
    }
    fn prepare_blood(
        &mut self,
        engine: &Engine,
        world: &WorldView,
        session: &NativeSession,
        fx: &mut SpellFxBindings,
    ) {
        for receipt in std::mem::take(&mut self.pending) {
            let Some(input) = session.melee_blood_input(world, &receipt) else {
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
            let Some(victim) = input
                .victim
                .entity
                .and_then(|entity| world.client_actor_entity_world(engine, entity))
            else {
                self.no_visual += 1;
                continue;
            };
            let (_, rotation, position) = victim.to_scale_rotation_translation();
            let attacker = input
                .attacker
                .and_then(|a| {
                    a.entity
                        .and_then(|entity| world.client_actor_entity_world(engine, entity))
                })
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
            fx.queue(Command::MeleeBlood {
                owner: input.victim,
                effect: EffectBinding {
                    stage: Stage::Impact,
                    attachment: play.attachment,
                    effect_id: play.effect.effect_id,
                    path: play.effect.path,
                },
            });
            self.queued_blood += 1;
        }
    }
    pub(super) fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"pending":self.pending.len(),"next_frame":self.next_frame.len(),"queued_blood":self.queued_blood,
            "source_gated_or_unavailable":self.no_visual,"unbound":["natural/weapon impact sound"]})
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
            attacker: Some(
                menilla_world::effects::client::Owner {
                    guid: 7,
                    allocation: 1,
                }
                .unbound(),
            ),
            victim: Some(
                menilla_world::effects::client::Owner {
                    guid: 8,
                    allocation: 2,
                }
                .unbound(),
            ),
            pos: None,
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
