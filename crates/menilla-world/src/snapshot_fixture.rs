//! Fixtures use the world's live WMO admissions without changing its compositor.
use crate::{
    WorldView,
    interior::{RetainedDrawPart, RetainedWmoSource},
};
use anyhow::{Context, Result};
use menilla_assets::{
    source_light_gpu::SourceLightBindings,
    static_gx::{FrameRegion, GxView, Region, StaticGxFrame, bake_region},
};
use myth::{assets::AssetServer, prelude::*, renderer::OpaqueDrawIdentity};
use std::{collections::HashMap, sync::Arc};

pub struct GxSource {
    view: GxView,
    lights: Arc<SourceLightBindings>,
    sources: Vec<RetainedWmoSource>,
}

#[derive(Default)]
pub struct GxBakeCache {
    next_key: u64,
    regions: HashMap<NodeHandle, CachedRegion>,
}

struct CachedRegion {
    key: u64,
    source: Arc<[RetainedDrawPart]>,
    bake: Arc<Region>,
}

impl GxSource {
    pub fn collect(world: &WorldView, scene: &Scene, assets: &AssetServer) -> Result<Self> {
        let camera = scene.active_camera.context("missing WMO source camera")?;
        let mut absolute = scene
            .world_transform(camera)
            .context("missing WMO camera transform")?;
        absolute.translation += myth::math::Vec3A::from(world.origin);
        let clip_from_view = scene
            .camera(camera)
            .and_then(|camera| camera.unjittered_view_projection_for_world(&Affine3A::IDENTITY))
            .context("invalid WMO projection")?;
        let lights = world.lights.bindings();
        Ok(Self {
            view: GxView {
                clip_from_view,
                view_from_world: Mat4::from(absolute.inverse()),
                eye_absolute: absolute.translation.into(),
                mip_bias: 0.,
            },
            sources: world
                .rooms
                .retained_wmos(scene, assets, world.origin, &lights),
            lights,
        })
    }

    pub fn drawn_leaves(&self) -> impl Iterator<Item = NodeHandle> + '_ {
        self.sources.iter().flat_map(|source| {
            source
                .parts
                .iter()
                .filter(|part| part.state.drawn)
                .map(|part| part.draw.node)
        })
    }

    pub fn publish(
        &self,
        cache: &mut GxBakeCache,
        leaves: &HashMap<NodeHandle, NodeHandle>,
    ) -> Result<(StaticGxFrame, Vec<OpaqueDrawIdentity>)> {
        let mut regions = Vec::new();
        let mut draws = Vec::new();
        for source in &self.sources {
            if !source.parts.iter().any(|part| part.state.drawn) {
                continue;
            }
            let parts = source.parts.shared();
            if cache
                .regions
                .get(&source.root)
                .is_none_or(|cached| !Arc::ptr_eq(&cached.source, parts))
            {
                let items = parts
                    .iter()
                    .map(|part| part.item.clone())
                    .collect::<Vec<_>>();
                cache.next_key += 1;
                cache.regions.insert(
                    source.root,
                    CachedRegion {
                        key: cache.next_key,
                        source: parts.clone(),
                        bake: Arc::new(bake_region(&items)?),
                    },
                );
            }
            let cached = &cache.regions[&source.root];
            let mut states = Vec::with_capacity(cached.bake.draws.len());
            for draw in &cached.bake.draws {
                let index = usize::try_from(draw.id)?;
                let state = source.parts.state(index);
                let part = &parts[index];
                if state.drawn {
                    draws.push(OpaqueDrawIdentity {
                        node: *leaves
                            .get(&part.draw.node)
                            .context("retained WMO cohort changed")?,
                        ..part.draw
                    });
                }
                states.push(state);
            }
            regions.push(FrameRegion {
                key: cached.key,
                region: cached.bake.clone(),
                states,
            });
        }
        let frame = StaticGxFrame::new(self.view, regions, &self.lights)?;
        Ok((frame, draws))
    }
}
