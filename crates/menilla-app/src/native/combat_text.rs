//! Native consumers of the source WORLDTEXTSTRING emitters and shared UI atlas.
use crate::client::{
    NativeSession, combat_fx_input::MeleeReceipt, combat_text_input::CombatTextReceipt,
};
use anyhow::Result;
use menilla_assets::source_attachments::{Endpoint, SourceEndpoints};
use menilla_world::{
    WorldView,
    effects::client::{Owner, RenderOwner},
    presentation::combat_text::{Anchor, CombatText, DamageSource, Spawn},
    ui::{StockUi, UiHost},
};
use myth::prelude::*;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct CombatTextBindings {
    text: CombatText,
    pending: Vec<CombatTextReceipt>,
    bound_pending: Vec<(CombatTextReceipt, RenderOwner)>,
    endpoints: BTreeMap<String, SourceEndpoints>,
    unavailable: u64,
}
impl CombatTextBindings {
    /// Logout destroys the source font handle as well as text slots.
    /// ReloadUI keeps this owner/font; it must not invoke this world teardown.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
    /// A source world cut rejects only unadmitted old-map anchors. Already
    /// admitted strings keep their absolute snapshots, birth times and font.
    pub(super) fn clear_scene(&mut self) {
        self.pending.clear();
        self.bound_pending.clear();
        self.endpoints.clear();
        self.unavailable = 0;
    }
    pub(super) fn begin_frame(&mut self, dt: f32) {
        self.text.advance(dt);
    }
    /// The actual Roster-load tail's receipt; never a later live-VM read.
    pub(super) fn bind_source_font(&mut self, font: Option<String>) {
        self.text.bind_source_font(font);
    }
    pub(super) fn queue(&mut self, receipt: CombatTextReceipt) {
        self.pending.push(receipt);
    }
    pub(super) fn melee(
        &mut self,
        world: &WorldView,
        session: &NativeSession,
        receipt: &MeleeReceipt,
    ) {
        let (Some(attacker), Some(victim)) = (receipt.attacker, receipt.victim) else {
            return;
        };
        if victim.entity.is_none() && attacker.entity.is_none() {
            self.pending.extend(session.melee_floating_text(receipt));
            return;
        }
        let objects = session.objects();
        let Some(fields) =
            crate::client::combat_fx_input::melee_fields(&objects, Some(world), attacker)
        else {
            return;
        };
        if crate::client::combat_fx_input::melee_fields(&objects, Some(world), victim).is_none() {
            return;
        }
        let me = objects.self_guid();
        let source = if me == Some(attacker.guid) {
            Some(DamageSource::Player)
        } else {
            me.filter(|&guid| {
                fields.unit_summoned_by() == Some(guid) || fields.unit_created_by() == Some(guid)
            })
            .map(|_| DamageSource::Pet)
        };
        let target_is_self = me == Some(victim.guid);
        drop(objects);
        if let Some(receipt) = source.and_then(|source| {
            session.melee_entity_floating_text(
                victim.logical(),
                source,
                target_is_self,
                &receipt.swing,
            )
        }) {
            self.bound_pending.push((receipt, victim));
        }
    }
    /// A real missile arrival, never its packet receipt or a timer guessed by
    /// the UI. The ordinary float pass runs later in this same rendered frame.
    pub(super) fn miss(
        &mut self,
        session: &NativeSession,
        caster: Owner,
        target: Owner,
        spell: u32,
        code: u8,
    ) {
        self.pending
            .extend(session.missile_floating_text(caster, target, spell, code));
    }
    pub(super) fn miss_bound(
        &mut self,
        world: &WorldView,
        session: &NativeSession,
        caster: RenderOwner,
        target: RenderOwner,
        spell: u32,
        code: u8,
    ) {
        let (Some(caster_entity), Some(target_entity)) = (caster.entity, target.entity) else {
            return;
        };
        let entities = world.client_actor_entities();
        if !entities.iter().any(|a| a.entity == caster_entity)
            || !entities.iter().any(|a| a.entity == target_entity)
        {
            return;
        }
        let objects = session.objects();
        let self_guid = objects.self_guid();
        let self_entity = self_guid.and_then(|g| world.client_actor_entity(g));
        let source = if self_entity == Some(caster_entity) {
            Some(DamageSource::Player)
        } else {
            let fields = world.client_actor_retired_store(caster_entity).or_else(|| {
                objects
                    .object(caster.guid)
                    .filter(|r| {
                        r.allocation == caster.allocation
                            && world.client_actor_entity_for_owner(caster.logical())
                                == Some(caster_entity)
                    })
                    .map(|r| &r.fields)
            });
            fields
                .filter(|f| {
                    self_guid.is_some_and(|g| {
                        f.unit_summoned_by() == Some(g) || f.unit_created_by() == Some(g)
                    })
                })
                .map(|_| DamageSource::Pet)
        };
        drop(objects);
        if let Some(receipt) = source.and_then(|source| {
            session.missile_entity_floating_text(
                target.logical(),
                source,
                self_entity == Some(target_entity),
                spell,
                code,
            )
        }) {
            self.bound_pending.push((receipt, target));
        }
    }
    /// After the one pose/transform settlement and both source impact readers;
    /// before prepare_combat_text and the single UI prepare_render call.
    pub(super) fn frame(
        &mut self,
        engine: &Engine,
        world: &WorldView,
        session: &NativeSession,
    ) -> Result<()> {
        let Some(ui) = session.world_ui.as_ref() else {
            self.pending.clear();
            self.bound_pending.clear();
            self.text.finish_batch();
            return Ok(());
        };
        self.text.set_source_options(&ui.script);
        let origin = menilla_assets::wow_to_myth(world.origin_wow());
        let mut first_error = None;
        for receipt in std::mem::take(&mut self.pending) {
            let Some(feet) = session.floating_text_target(receipt.target) else {
                self.unavailable += 1;
                continue;
            };
            let overhead = match world.client_spell_actor_frame(
                engine,
                receipt.target.guid,
                &mut self.endpoints,
                // Current actor publication has no attached mount/seat graph.
                // A descriptor alone cannot elect the source MountChild slot29.
                Endpoint::NamePoint { mounted: false },
                &BTreeMap::new(),
            ) {
                Ok(Some(frame)) => frame.attachment.w_axis.truncate(),
                Ok(None) => {
                    // Before model publication the source has bbox height zero.
                    // A loaded non-rig model still supplies its real header box.
                    if let Some(root) = world.client_actor_world_frame(engine, receipt.target.guid)
                    {
                        let (scale, _, feet) = root.to_scale_rotation_translation();
                        let height = world
                            .client_actor_model(receipt.target.guid)
                            .and_then(|m| m.authored_bounds.as_ref())
                            .map_or(0., |b| (b.bbox_max[2] - b.bbox_min[2]).max(0.));
                        feet + Vec3::Y * (scale.y * height * 1.25)
                    } else {
                        menilla_assets::wow_to_myth(feet) - origin
                    }
                }
                Err(error) => {
                    self.unavailable += 1;
                    first_error.get_or_insert(error);
                    continue;
                }
            };
            let Some(entity) = world.client_actor_entity_for_owner(receipt.target) else {
                self.unavailable += 1;
                continue;
            };
            let anchor = Anchor::Entity {
                scene: world.client_actor_scene_handle(),
                node: entity.to_bits(),
            };
            self.text.spawn_from_ui(
                Spawn {
                    anchor,
                    overhead: overhead + origin,
                    text: receipt.text,
                    category: receipt.category,
                    color: receipt.color,
                },
                &ui.script,
            );
        }
        for (receipt, owner) in std::mem::take(&mut self.bound_pending) {
            let Some(entity) = owner.entity else { continue };
            let Some(transform) = world.client_actor_entity_world(engine, entity) else {
                self.unavailable += 1;
                continue;
            };
            let overhead = match world.client_spell_entity_frame(
                engine,
                entity,
                &mut self.endpoints,
                Endpoint::NamePoint { mounted: false },
                &BTreeMap::new(),
            ) {
                Ok(Some(frame)) => frame.attachment.w_axis.truncate(),
                Ok(None) => {
                    let (scale, _, feet) = Mat4::from(transform).to_scale_rotation_translation();
                    feet + Vec3::Y
                        * (scale.y * world.client_spell_entity_name_height(entity) * 1.25)
                }
                Err(error) => {
                    self.unavailable += 1;
                    first_error.get_or_insert(error);
                    continue;
                }
            };
            let anchor = Anchor::Entity {
                scene: world.client_actor_scene_handle(),
                node: entity.to_bits(),
            };
            self.text.spawn_from_ui(
                Spawn {
                    anchor,
                    overhead: overhead + origin,
                    text: receipt.text,
                    category: receipt.category,
                    color: receipt.color,
                },
                &ui.script,
            );
        }
        // Source admits every spawn before reaping old slots.
        self.text.finish_batch();
        first_error.map_or(Ok(()), Err)
    }
    pub(super) fn prepare<H: UiHost>(
        &mut self,
        ui: &mut StockUi<H>,
        view_projection: &Mat4,
        origin_wow: [f32; 3],
    ) {
        // Retained source positions are absolute, while each streamed WorldView
        // renders around its own local origin. Only projection changes on port.
        let absolute_projection =
            *view_projection * Mat4::from_translation(-menilla_assets::wow_to_myth(origin_wow));
        ui.prepare_combat_text_bound(&mut self.text, &absolute_projection);
    }
    pub(super) fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"world_text":self.text.stats(),"pending":self.pending.len(),"unavailable":self.unavailable})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use menilla_world::presentation::combat_text::TextBody;

    #[test]
    fn world_cut_drops_unadmitted_anchors_but_keeps_live_strings_birth_time_and_login_font() {
        let mut text = CombatTextBindings::default();
        text.bind_source_font(Some("Fonts\\Login.ttf".into()));
        text.text.spawn(Spawn {
            anchor: 1.into(),
            overhead: Vec3::new(-8900., 90., 130.),
            text: TextBody::Literal("53".into()),
            category: 0,
            color: None,
        });
        text.queue(CombatTextReceipt {
            target: Owner {
                guid: 7,
                allocation: 1,
            },
            text: TextBody::Word("MISS"),
            category: 3,
            color: None,
        });
        text.begin_frame(0.25);
        text.clear_scene();
        assert!(text.pending.is_empty());
        assert_eq!(text.text.stats()["active"].as_u64(), Some(1));
        assert_eq!(text.text.stats()["font"].as_str(), Some("Fonts\\Login.ttf"));
        text.begin_frame(1.26);
        text.text.finish_batch();
        assert_eq!(
            text.text.stats()["active"].as_u64(),
            Some(0),
            "a world cut cannot restart the source lifetime"
        );
        text.clear();
        text.bind_source_font(Some("Fonts\\NextLogin.ttf".into()));
        assert_eq!(
            text.text.stats()["font"].as_str(),
            Some("Fonts\\NextLogin.ttf")
        );
    }
}
