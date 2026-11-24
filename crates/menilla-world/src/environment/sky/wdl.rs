//! Pinned wdl.rs resident ring + wdl.wgsl horizon law, Myth resource backend.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::resources::{node, wow, SkyResources};
use benilla_formats::WdlFile;
use menilla_assets::{
    model_lighting::{ModelLightHeader, ResolvedModelLighting},
    source_wmo_portal::{visibility::ExteriorGate, Aabb},
};
use myth::resources::{material::MaterialSettings, myth_material};
use myth::{assets::AssetServer, prelude::*};
use std::{collections::BTreeMap, sync::Arc};
const SHADER: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../menilla-assets/src/environment/shaders/source_wdl_backend.wgsl"
));
#[myth_material(shader="wow/source_wdl", shader_template_src=SHADER, depth_shader_template_src=SHADER, forward_opaque_depth, extracted_rendering, crate_path="myth::resources")]
pub struct SourceWdlMaterial {
    #[uniform]
    pub fog_color: Vec4,
    #[uniform]
    pub fog_params: Vec4,
}
impl SourceWdlMaterial {
    pub fn source() -> Self {
        let m = Self::default();
        *m.settings_mut() = MaterialSettings {
            alpha_mode: AlphaMode::Opaque,
            blend_state: None,
            alpha_to_coverage: false,
            depth_write: true,
            depth_test: true,
            side: Side::Double,
        };
        m.pipeline_overrides_mut().depth_compare = Some(wgpu::CompareFunction::GreaterEqual);
        m
    }
}
struct Tile {
    node: NodeHandle,
    geometry: GeometryHandle,
    bounds: Aabb,
}
/// Original radius 5 (the pinned source's documented deviation from WoW 3),
/// eight new tiles per frame, complete heightfield retained for flare sampling.
pub struct SourceWdl {
    data: Option<Arc<WdlFile>>,
    resources: SkyResources,
    material: MaterialHandle,
    loaded: BTreeMap<(u32, u32), Tile>,
    last_light: Option<[Vec4; 2]>,
    origin: Option<Vec3>,
}
impl SourceWdl {
    pub fn hide(&self, scene: &mut Scene) {
        for tile in self.loaded.values() {
            scene.edit_node(tile.node).set_visible(false);
        }
    }

    pub fn despawn(self, scene: &mut Scene) {
        for tile in self.loaded.values() {
            scene.remove_node(tile.node);
        }
    }

    pub fn spawn(assets: &AssetServer, data: Option<Arc<WdlFile>>) -> Self {
        let mut resources = SkyResources::new(assets);
        let material = resources.material(Material::new_custom(SourceWdlMaterial::source()));
        Self {
            data,
            resources,
            material,
            loaded: BTreeMap::new(),
            last_light: None,
            origin: None,
        }
    }
    pub fn available(&self) -> bool {
        self.data.is_some()
    }
    pub fn loaded_tiles(&self) -> usize {
        self.loaded.len()
    }
    #[cfg(test)]
    pub(crate) fn pending_tiles(&self, eye: Vec3, origin: Vec3) -> usize {
        let absolute = eye + origin;
        self.data.as_ref().map_or(0, |data| {
            data.tiles_in_ring(-absolute.z, -absolute.x, 5)
                .into_iter()
                .filter(|tile| !self.loaded.contains_key(tile))
                .count()
        })
    }
    #[cfg(test)]
    pub(crate) fn loaded_nodes(&self) -> Vec<((u32, u32), NodeHandle)> {
        self.loaded
            .iter()
            .map(|(tile, value)| (*tile, value.node))
            .collect()
    }
    /// Absolute source-render coordinates; returns absolute WoW Z/render Y.
    pub fn height_under(&self, p: Vec3) -> Option<f32> {
        self.data.as_ref()?.height_at(-p.z, -p.x)
    }
    pub fn sync(
        &mut self,
        scene: &mut Scene,
        eye: Vec3,
        origin: Vec3,
        light: Option<&ResolvedModelLighting>,
        fog_enabled: bool,
        exterior: Option<&ExteriorGate>,
    ) {
        if self.origin.is_some_and(|old| old != origin) {
            for (_, t) in std::mem::take(&mut self.loaded) {
                scene.remove_node(t.node);
                self.resources.release_geometry(t.geometry);
            }
        }
        self.origin = Some(origin);
        let (Some(data), Some(light), Some(gate)) = (&self.data, light, exterior) else {
            for t in self.loaded.values() {
                if let Some(n) = scene.node_mut(t.node) {
                    n.visible = false;
                }
            }
            return;
        };
        let h = ModelLightHeader::pack(light, fog_enabled);
        let rows = [Vec4::from_array(h.rows[4]), Vec4::from_array(h.rows[5])];
        if self.last_light != Some(rows) {
            if let Some(mat) = self.resources.assets.materials.get(self.material) {
                if let Some(m) = mat.as_custom::<SourceWdlMaterial>() {
                    m.set_fog_color(rows[0]);
                    m.set_fog_params(rows[1]);
                    self.last_light = Some(rows);
                }
            }
        }
        let absolute = eye + origin;
        let desired = data.tiles_in_ring(-absolute.z, -absolute.x, 5);
        let stale = self
            .loaded
            .keys()
            .filter(|k| !desired.contains(k))
            .copied()
            .collect::<Vec<_>>();
        for k in stale {
            if let Some(t) = self.loaded.remove(&k) {
                scene.remove_node(t.node);
                self.resources.release_geometry(t.geometry);
            }
        }
        for coords in desired
            .into_iter()
            .filter(|c| !self.loaded.contains_key(c))
            .take(8)
            .collect::<Vec<_>>()
        {
            let Some(tile) = data.tile_mesh(coords.0, coords.1) else {
                continue;
            };
            let absolute = tile.positions.iter().map(|p| wow(*p)).collect::<Vec<_>>();
            let min = absolute
                .iter()
                .copied()
                .fold(Vec3::splat(f32::INFINITY), Vec3::min);
            let max = absolute
                .iter()
                .copied()
                .fold(Vec3::splat(f32::NEG_INFINITY), Vec3::max);
            let pos = absolute
                .iter()
                .map(|p| (*p - origin).to_array())
                .collect::<Vec<_>>();
            let geometry =
                self.resources
                    .geometry(&pos, &[], &vec![[0.; 2]; pos.len()], &[], &tile.indices);
            let node = node(scene, geometry, self.material);
            self.loaded.insert(
                coords,
                Tile {
                    node,
                    geometry,
                    bounds: Aabb::from_min_max(min, max),
                },
            );
        }
        for tile in self.loaded.values() {
            if let Some(n) = scene.node_mut(tile.node) {
                n.visible = gate.admits(&myth::math::Affine3A::IDENTITY, Some(&tile.bounds));
            }
        }
    }
}
