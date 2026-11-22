//! Native target ring seated on the selected allocation's actual network entity.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use crate::{
    effects::client::Owner,
    runtime::{
        camera::collision::CollisionWorld,
        source_target_ring::{
            self as ring, MountedFootprint, RingSubject, SelectorInput, SourceTargetRing,
        },
        source_visibility::live_world,
    },
    WorldView,
};
use anyhow::Result;
use benilla_formats::{Chain, DEGENERATE_RING_FOOTPRINT};
use menilla_assets::effects::WowEffectPass;
use myth::prelude::*;
use std::cell::OnceCell;

#[derive(Clone, Copy)]
pub struct ClientTargetRing {
    pub owner: Owner,
    pub relation: SelectorInput,
    pub combat_flash: Option<[f32; 3]>,
}

#[derive(Default)]
pub(crate) struct TargetRingDraw {
    pass: OnceCell<Option<WowEffectPass>>,
    geometry: SourceTargetRing,
    bias: Option<i32>,
}

impl TargetRingDraw {
    pub(crate) fn hide(&mut self) {
        self.geometry.hide();
    }

    fn update(
        &mut self,
        chain: &Chain,
        subject: RingSubject,
        view_projection: Mat4,
        (eye, forward): (Vec3, Vec3),
        (world, revision): (&CollisionWorld, u64),
        bias: i32,
    ) {
        let changed = self
            .geometry
            .update_native(subject, eye, forward, world, revision);
        if self.geometry.vertex_count() == 0 {
            return;
        }
        let bias_changed = self.bias.replace(bias) != Some(bias);
        self.pass.get_or_init(|| match ring::texture(chain) {
            Ok(texture) => Some(WowEffectPass::new(vec![texture])),
            Err(error) => {
                log::warn!("source selection ring texture: {error:#}");
                None
            }
        });
        if let Some(pass) = self.pass.get_mut().and_then(Option::as_mut) {
            let view_projection = view_projection.to_cols_array_2d();
            if changed || bias_changed {
                pass.set_frame(
                    self.geometry.frame_with_depth_bias(0, bias),
                    view_projection,
                );
            } else {
                pass.set_view_projection(view_projection);
            }
        }
    }

    pub(crate) fn pass_mut(&mut self) -> Option<&mut WowEffectPass> {
        if self.geometry.vertex_count() == 0 {
            return None;
        }
        self.pass.get_mut()?.as_mut()
    }

    pub(crate) fn vertex_count(&self) -> usize {
        self.geometry.vertex_count()
    }
}

impl WorldView {
    pub fn present_client_target_ring(
        &mut self,
        engine: &Engine,
        selected: Option<ClientTargetRing>,
        depth_bias: i32,
    ) -> Result<()> {
        let facts = selected
            .filter(|_| self.client_pick_ready())
            .and_then(|target| self.client_ring_facts(engine, target));
        let Some((subject, eye, forward, view_projection)) = facts else {
            if let Some(atmosphere) = &mut self.atmosphere {
                atmosphere.target_ring.hide();
            }
            return Ok(());
        };
        if self.atmosphere.is_none() {
            return Ok(());
        }
        let world = self.client_static_camera_collision(engine)?;
        if let Some(atmosphere) = &mut self.atmosphere {
            atmosphere.target_ring.update(
                &self.chain,
                subject,
                view_projection,
                (eye, forward),
                (&world, self.client_static_collision_revision),
                depth_bias,
            );
        }
        Ok(())
    }

    fn client_ring_facts(
        &self,
        engine: &Engine,
        target: ClientTargetRing,
    ) -> Option<(RingSubject, Vec3, Vec3, Mat4)> {
        let entity = self.client_actor_entity_for_owner(target.owner)?;
        let actor = self.client_actors.actors.get(&target.owner.guid)?;
        let scene = engine.scene_manager.get_scene(self.scene_handle)?;
        let unit = live_world(scene, entity)?;
        let camera = live_world(scene, self.camera.node)?;
        let projection = scene
            .camera(self.camera.node)?
            .unjittered_view_projection_for_world(&camera)?;
        let subject = RingSubject {
            feet: unit.translation.into(),
            local_radius: actor
                .decoded
                .as_ref()
                .map_or(DEGENERATE_RING_FOOTPRINT, |model| {
                    ring::model_footprint(&model.metadata)
                }),
            scale_x: scene.node(entity)?.transform.scale.x,
            mount: actor.mount.visual.as_ref().map(|mount| MountedFootprint {
                local_radius: ring::model_footprint(&mount.source.decoded.metadata),
                scale: mount.scale,
            }),
            relation: target.relation,
            combat_flash: target.combat_flash,
        };
        Some((
            subject,
            camera.translation.into(),
            camera.transform_vector3(Vec3::NEG_Z),
            projection,
        ))
    }
}
