//! Source unit blob shadows on real resident receivers and published owner facts.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::camera::collision::CollisionWorld;
use menilla_assets::{
    effects::{FxBatch, FxBlend, FxFrame, FxVertex},
    source_blob_shadow::{
        BlobBounds, BlobPose, MountedBounds, SourceBlobShadow, SourceDecalReceivers, DECAL_RASTER,
        SHADOW_SORT,
    },
    source_creature_animation::PreparedAnimations,
    DecodedModel,
};
use myth::prelude::*;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};

pub struct BlobSubject<'a> {
    pub root: NodeHandle,
    pub model: &'a Arc<DecodedModel>,
    pub alpha: f32,
    pub drawn: bool,
    pub mount: Option<MountedBounds>,
}
struct ModelBounds {
    model: Weak<DecodedModel>,
    bounds: Option<BlobBounds>,
}
struct Instance {
    model: Weak<DecodedModel>,
    shadow: SourceBlobShadow,
    seen: u64,
}
pub struct SourceBlobShadows {
    receivers: Option<Arc<SourceDecalReceivers>>,
    origin: Vec3,
    models: Vec<ModelBounds>,
    instances: BTreeMap<NodeHandle, Instance>,
    serial: u64,
}
impl SourceBlobShadows {
    pub fn new(receivers: Option<Arc<SourceDecalReceivers>>, origin: Vec3) -> Self {
        Self {
            receivers,
            origin,
            models: vec![],
            instances: BTreeMap::new(),
            serial: 0,
        }
    }
    pub fn sync<'a>(&mut self, scene: &Scene, subjects: impl IntoIterator<Item = BlobSubject<'a>>) {
        let Some(receivers) = self.receivers.clone() else {
            self.instances.clear();
            return;
        };
        self.sync_subjects(
            scene,
            subjects.into_iter().map(|subject| (subject, 1.)),
            |shadow, pose| shadow.sync(pose, &receivers),
        );
    }

    // The native actor's optional landed mount selects its decoded Stand box and
    // scale before projecting on the same immutable ADT/WMO query as picking.
    pub(crate) fn sync_resident<'a>(
        &mut self,
        scene: &Scene,
        collision: &CollisionWorld,
        revision: u64,
        subjects: impl IntoIterator<Item = (BlobSubject<'a>, f32)>,
    ) {
        self.sync_subjects(scene, subjects, |shadow, pose| {
            shadow.sync_with_receivers(pose, revision, |min, max, emit| {
                collision.visit_decal_receivers(min, max, emit);
            });
        });
    }

    fn sync_subjects<'a>(
        &mut self,
        scene: &Scene,
        subjects: impl IntoIterator<Item = (BlobSubject<'a>, f32)>,
        mut project: impl FnMut(&mut SourceBlobShadow, BlobPose),
    ) {
        self.serial = self.serial.wrapping_add(1);
        for (subject, display_scale) in subjects {
            let Some(world) = super::source_visibility::live_world(scene, subject.root) else {
                continue;
            };
            let weak = Arc::downgrade(subject.model);
            if self
                .instances
                .get(&subject.root)
                .is_none_or(|instance| !instance.model.ptr_eq(&weak))
            {
                let bounds = self
                    .models
                    .iter()
                    .find(|entry| entry.model.ptr_eq(&weak))
                    .map(|entry| entry.bounds)
                    .unwrap_or_else(|| {
                        let bounds = stand_bounds(subject.model);
                        self.models.push(ModelBounds {
                            model: weak.clone(),
                            bounds,
                        });
                        bounds
                    });
                self.instances.insert(
                    subject.root,
                    Instance {
                        model: weak,
                        shadow: SourceBlobShadow::new(bounds),
                        seen: self.serial,
                    },
                );
            }
            let instance = self
                .instances
                .get_mut(&subject.root)
                .expect("installed blob owner");
            instance.seen = self.serial;
            let (scale, rotation, position) = world.to_scale_rotation_translation();
            project(
                &mut instance.shadow,
                BlobPose {
                    feet: position + self.origin,
                    rotation,
                    scale_x: scale.x * display_scale,
                    alpha: subject.alpha,
                    drawn: subject.drawn,
                    mount: subject.mount,
                },
            );
        }
        self.instances
            .retain(|_, instance| instance.seen == self.serial);
        self.models.retain(|entry| entry.model.strong_count() != 0);
    }
    /// Fixed pre-water rung2, after the additive selection ring. The existing
    /// source FX Multiply lane implements c.rgb*c.a with DST/ONE_MINUS_SRC_ALPHA.
    pub fn frame(&self, texture: usize, eye: Vec3, forward: Vec3) -> FxFrame {
        self.frame_with_bias(texture, eye, forward, DECAL_RASTER)
    }

    pub(crate) fn frame_with_bias(
        &self,
        texture: usize,
        eye: Vec3,
        forward: Vec3,
        depth_bias: i32,
    ) -> FxFrame {
        let forward = forward.normalize_or(Vec3::NEG_Z);
        let mut owners: Vec<_> = self
            .instances
            .values()
            .filter(|i| !i.shadow.vertices().is_empty())
            .map(|i| {
                (
                    -(i.shadow.anchor() - self.origin - eye).dot(forward) + SHADOW_SORT,
                    &i.shadow,
                )
            })
            .collect();
        owners.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut vertices = Vec::new();
        for (_, shadow) in owners {
            vertices.extend(shadow.vertices().iter().map(|v| FxVertex {
                position: (Vec3::from_array(v.position) - self.origin).to_array(),
                uv: v.uv,
                color: v.color,
            }));
        }
        if vertices.is_empty() {
            return FxFrame::default();
        }
        // Rung::SHADOW_SORT has its own disjoint pre-water band. All owner
        // draws share texture/state, so indexed primitive order can retain the
        // original stable owner ordering in one draw without a new GPU pass.
        FxFrame {
            batches: vec![FxBatch {
                owner_sort_key: Some(SHADOW_SORT),
                texture,
                blend: FxBlend::Multiply,
                depth_bias,
                indices: (0..vertices.len() as u32).collect(),
                vertices,
                ..Default::default()
            }],
        }
    }
    pub fn diagnostics(&self) -> Value {
        json!({"source":"benilla blob_shadow Stand box, source RenderAlpha, whole-body admission",
            "owners":self.instances.len(),
            "effective_owners":self.instances.values().filter(|i|!i.shadow.vertices().is_empty()).count(),
            "triangles":self.instances.values().map(|i|i.shadow.vertices().len()/3).sum::<usize>(),
            "batches":usize::from(self.instances.values().any(|i|!i.shadow.vertices().is_empty())),
            "batching":"same-state shadow rung; stable owner depth ordering retained inside indexed geometry",
            "vertices":self.instances.values().map(|i|i.shadow.vertices().len()).sum::<usize>(),
            "rebuilds":self.instances.values().map(|i|i.shadow.rebuilds()).sum::<u64>(),
            "receivers":self.receivers.as_ref().map_or(0,|r|r.receiver_count()),
            "rung":SHADOW_SORT,"body_models_cached":self.models.len()})
    }
}

fn stand_bounds(model: &DecodedModel) -> Option<BlobBounds> {
    let prepared = PreparedAnimations::from_metadata(&model.metadata, false).ok()?;
    let stand = prepared
        .catalog
        .as_ref()
        .map_or(0, |catalog| prepared.animations.resolve(0, catalog).id);
    let clip = model
        .source_rig
        .as_ref()?
        .animations
        .iter()
        .find(|clip| clip.anim_id == stand)?;
    let a = menilla_assets::wow_to_myth(clip.bounds_min);
    let b = menilla_assets::wow_to_myth(clip.bounds_max);
    Some(BlobBounds {
        min: a.min(b),
        max: a.max(b),
    })
}
