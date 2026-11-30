//! Map-owned rigid MDDFs keep their physical mesh leaves. A region selects
//! exterior visibility and camera-distance work before visiting placements.
use super::{
    doodad_fade, doodad_fade_band, publish_sampled_part, Aabb, Affine3A, AssetServer, ConstantPart,
    ExteriorGate, MaterialHandle, NodeHandle, PartGate, PublishedModelBatch, Scene, ShadeSelector, Vec2,
    Vec3,
};
use menilla_assets::{
    source_light_gpu::{PlacementAlphaSlot, SourceLightBindings},
    static_gx::{CELL_SIZE, ItemState},
};
use myth::resources::{geometry::BoundingBox, GeometryHandle, TextureHandle};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::{Arc, OnceLock},
};

type Cell = (i32, i32);

pub(super) struct OutdoorPart {
    pub(super) node: NodeHandle,
    pub(super) bound: Aabb,
    pub(super) geometry: GeometryHandle,
    pub(super) geometry_epoch: Option<(u32, u64)>,
    pub(super) geometry_bound: Option<BoundingBox>,
    pub(super) material: MaterialHandle,
    pub(super) gx_material: super::rigid_placement::OutdoorGxMaterialStamp,
    pub(super) texture: Option<TextureHandle>,
    pub(super) source: Arc<PublishedModelBatch>,
    pub(super) constant: ConstantPart,
}

struct Placement {
    absolute: Affine3A,
    center: Vec2,
    radius: f32,
    shade: ShadeSelector,
    parts: Vec<OutdoorPart>,
    alpha: Option<f32>,
    fade_slot: Option<PlacementAlphaSlot>,
}

#[derive(Clone, Copy, PartialEq)]
enum Distance {
    Near,
    Far,
    Crossing(Vec2),
}

impl Placement {
    fn publish(
        &mut self,
        scene: &mut Scene,
        assets: &AssetServer,
        exterior: &ExteriorGate,
        selection: Selection,
        portal_changed: bool,
        distance: Distance,
    ) {
        let alpha = match distance {
            Distance::Near => 1.,
            Distance::Far => 0.,
            Distance::Crossing(eye) => {
                let d = self.center - eye;
                doodad_fade(self.radius, (d.x * d.x + d.y * d.y).sqrt())
            }
        };
        let first = self.alpha.is_none();
        let alpha_changed = self.alpha != Some(alpha);
        if !alpha_changed && !portal_changed {
            return;
        }
        if alpha_changed {
            if let Some(slot) = &self.fade_slot {
                slot.set(alpha);
            }
        }
        for part in &mut self.parts {
            let visible = alpha > 0.
                && match selection {
                    Selection::Uniform(visible) => visible,
                    Selection::Windows(_) => exterior.admits(&self.absolute, Some(&part.bound)),
                };
            if alpha_changed {
                // publish_part leaves hidden lighting untouched. Initialize the immutable
                // spawn shade on every leaf, including those born behind a doorway or far
                // from the eye, then apply their true initial visibility.
                let gate = PartGate {
                    visible: first || visible,
                    alpha,
                    interior: Some(false),
                    shade: Some(self.shade.value()),
                    placed: true,
                    ..PartGate::default()
                };
                publish_sampled_part(
                    scene,
                    assets,
                    part.node,
                    part.material,
                    &part.source.materials,
                    Some(&mut part.constant),
                    gate,
                    None,
                    &mut None,
                    self.fade_slot.as_ref(),
                    #[cfg(feature = "scene-profile")]
                    None,
                );
            }
            if !alpha_changed || (first && !visible) {
                scene.edit_node(part.node).set_visible(visible);
            }
        }
        self.alpha = Some(alpha);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Selection {
    Uniform(bool),
    Windows(u64),
}

struct FaderBounds {
    min: Vec2,
    max: Vec2,
    near: f32,
    far: f32,
}

impl FaderBounds {
    fn distance(&self, eye: Vec2) -> Distance {
        // Match Benilla's conservative one-yard margin on whole-cell decisions.
        // Crossing cells sample the ordinary alpha directly on their existing leaves.
        let nearest = eye.clamp(self.min, self.max);
        let farthest_distance = (eye - self.min).abs().max((eye - self.max).abs()).length();
        if farthest_distance < self.near - 1. {
            Distance::Near
        } else if eye.distance(nearest) > self.far + 1. {
            Distance::Far
        } else {
            Distance::Crossing(eye)
        }
    }
}

struct RegionBounds {
    geometry: Aabb,
    faders: Option<FaderBounds>,
}

impl RegionBounds {
    fn from_placements<'a>(placements: impl Iterator<Item = &'a Placement>) -> Self {
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        let mut faders: Option<FaderBounds> = None;
        for p in placements {
            if let Some((near, far)) = doodad_fade_band(p.radius) {
                let b = faders.get_or_insert(FaderBounds {
                    min: p.center,
                    max: p.center,
                    near,
                    far,
                });
                b.min = b.min.min(p.center);
                b.max = b.max.max(p.center);
                b.near = b.near.min(near);
                b.far = b.far.max(far);
            }
            let basis = &p.absolute.matrix3;
            for part in &p.parts {
                let local = &part.bound;
                let center = p.absolute.transform_point3a(local.center);
                let extent = basis.x_axis.abs() * local.half_extents.x
                    + basis.y_axis.abs() * local.half_extents.y
                    + basis.z_axis.abs() * local.half_extents.z;
                min = min.min((center - extent).into());
                max = max.max((center + extent).into());
            }
        }
        let padding = (min.abs().max(max.abs()) + Vec3::ONE) * (8. * f32::EPSILON);
        Self {
            geometry: Aabb::from_min_max(min - padding, max + padding),
            faders,
        }
    }

    fn portal_selection(&self, exterior: &ExteriorGate, selection: Selection) -> Selection {
        if let (Selection::Windows(_), ExteriorGate::Windows(windows)) = (selection, exterior) {
            if !exterior.admits(&Affine3A::IDENTITY, Some(&self.geometry)) {
                return Selection::Uniform(false);
            }
            if windows.iter().any(|window| {
                window.half_spaces.iter().all(|plane| {
                    let distance = plane.normal_d().dot(self.geometry.center.extend(1.));
                    distance > plane.normal().abs().dot(self.geometry.half_extents)
                })
            }) {
                return Selection::Uniform(true);
            }
        }
        selection
    }
}

struct Region {
    assets: AssetServer,
    steady: HashMap<NodeHandle, Placement>,
    faders: HashMap<NodeHandle, Placement>,
    bounds: Option<RegionBounds>,
    published: Option<(Selection, Distance)>,
    retained: OnceLock<Option<RetainedCell>>,
}

struct RetainedPlacement {
    root: NodeHandle,
    fades: bool,
    members: Range<usize>,
}

struct RetainedCell {
    shared: Arc<[super::RetainedDrawPart]>,
    placements: Vec<RetainedPlacement>,
    source_indices: Vec<usize>,
}

impl RetainedCell {
    fn from_region(region: &Region, assets: &AssetServer) -> Option<Self> {
        let mut draws = Vec::new();
        let mut placements = Vec::new();
        let mut source_indices = Vec::new();
        let mut groups = HashSet::new();
        let mut can_batch = false;
        for (owners, fades) in [(&region.steady, false), (&region.faders, true)] {
            // bake_region preserves source order within each material bucket.
            let mut ordered: Vec<_> = owners.iter().collect();
            ordered.sort_unstable_by_key(|(&root, _)| root);
            for (&root, placement) in ordered {
                let first = draws.len();
                for (part_index, part) in placement.parts.iter().enumerate() {
                    let Some(mut source) = super::rigid_placement::outdoor_gx_source(
                        part, assets, placement.absolute, placement.shade,
                    ) else {
                        continue;
                    };
                    source.item.id = draws.len() as u64;
                    if !can_batch {
                        can_batch = !groups.insert((
                            source.item.texture,
                            source.item.cutout,
                            source.item.two_sided,
                        ));
                    }
                    draws.push(source);
                    source_indices.push(part_index);
                }
                if first < draws.len() {
                    placements.push(RetainedPlacement {
                        root,
                        fades,
                        members: first..draws.len(),
                    });
                }
            }
        }
        can_batch.then(|| Self {
            shared: draws.into(),
            placements,
            source_indices,
        })
    }

    fn visible_states(
        &self,
        region: &Region,
        distance: Distance,
        scene: &Scene,
        assets: &AssetServer,
        origin: Vec3,
        lights: &Arc<SourceLightBindings>,
        frustum: &myth::scene::camera::Frustum,
    ) -> Option<Vec<ItemState>> {
        let mut states = None;
        for owner in &self.placements {
            let placement = if owner.fades {
                if distance == Distance::Far {
                    continue;
                }
                &region.faders[&owner.root]
            } else {
                &region.steady[&owner.root]
            };
            // Check the placement's current draw alpha before any cached material
            // stamp. A changing row no longer revises the private base material.
            if placement.alpha != Some(1.) || !scene.node(owner.root).is_some_and(|n| n.visible) {
                continue;
            }
            let mut expected = placement.absolute;
            expected.translation -= myth::math::Vec3A::from(origin);
            for index in owner.members.clone() {
                let part = &placement.parts[self.source_indices[index]];
                if !scene.node(part.node).is_some_and(|n| n.visible) {
                    continue;
                }
                let Some(world) = scene.world_transform(part.node) else {
                    continue;
                };
                if !world.abs_diff_eq(expected, 1e-5) {
                    continue;
                }
                if part.geometry_bound.is_some_and(|bound| {
                    let bounds = bound.transform(&world);
                    bounds.is_finite() && !frustum.intersects_aabb(&bounds)
                }) {
                    continue;
                }
                if super::rigid_placement::outdoor_gx_drawn(
                    part, &self.shared[index], scene, assets, origin, placement.shade, lights,
                ) {
                    let states =
                        states.get_or_insert_with(|| vec![ItemState::default(); self.shared.len()]);
                    states[index].drawn = true;
                }
            }
        }
        states
    }
}

impl Region {
    fn visible_distance(
        &self,
        origin: Vec3,
        frustum: &myth::scene::camera::Frustum,
    ) -> Option<Distance> {
        let (selection, distance) = self.published?;
        if selection == Selection::Uniform(false)
            || (distance == Distance::Far && self.steady.is_empty())
        {
            return None;
        }
        let aabb = &self.bounds.as_ref()?.geometry;
        let center = Vec3::from(aabb.center) - origin;
        let extent = Vec3::from(aabb.half_extents);
        frustum
            .intersects_aabb(&BoundingBox { min: center - extent, max: center + extent })
            .then_some(distance)
    }

    fn publish(
        &mut self,
        scene: &mut Scene,
        exterior: &ExteriorGate,
        selection: Selection,
        eye: Vec2,
    ) {
        let bounds = self.bounds.get_or_insert_with(|| {
            RegionBounds::from_placements(self.steady.values().chain(self.faders.values()))
        });
        let selection = bounds.portal_selection(exterior, selection);
        let distance = bounds
            .faders
            .as_ref()
            .map_or(Distance::Near, |f| f.distance(eye));
        if self.published == Some((selection, distance)) {
            return;
        }
        let portal_changed = self.published.is_none_or(|(old, _)| old != selection);
        if portal_changed {
            for placement in self.steady.values_mut() {
                placement.publish(
                    scene,
                    &self.assets,
                    exterior,
                    selection,
                    true,
                    Distance::Near,
                );
            }
        }
        for placement in self.faders.values_mut() {
            placement.publish(
                scene,
                &self.assets,
                exterior,
                selection,
                portal_changed,
                distance,
            );
        }
        self.published = Some((selection, distance));
    }
}

#[derive(Default)]
pub(super) struct OutdoorRegions {
    regions: HashMap<Cell, Region>,
    owners: HashMap<NodeHandle, Cell>,
    published: Option<(Selection, Vec2)>,
}

impl OutdoorRegions {
    pub(super) fn len(&self) -> usize {
        self.owners.len()
    }

    pub(super) fn contains(&self, root: NodeHandle) -> bool {
        self.owners.contains_key(&root)
    }

    pub(super) fn insert(
        &mut self,
        root: NodeHandle,
        absolute: Affine3A,
        center: Vec3,
        radius: f32,
        shade: ShadeSelector,
        parts: Vec<OutdoorPart>,
        assets: &AssetServer,
        fade_slot: Option<PlacementAlphaSlot>,
    ) {
        debug_assert!(!parts.is_empty());
        self.remove(root);
        let cell = (
            (absolute.translation.x / CELL_SIZE).floor() as i32,
            (absolute.translation.z / CELL_SIZE).floor() as i32,
        );
        self.owners.insert(root, cell);
        let region = self.regions.entry(cell).or_insert_with(|| Region {
            assets: assets.clone(),
            steady: HashMap::new(),
            faders: HashMap::new(),
            bounds: None,
            published: None,
            retained: OnceLock::new(),
        });
        let members = if doodad_fade_band(radius).is_some() {
            &mut region.faders
        } else {
            &mut region.steady
        };
        members.insert(
            root,
            Placement {
                absolute,
                center: Vec2::new(center.x, center.z),
                radius,
                shade,
                parts,
                alpha: None,
                fade_slot,
            },
        );
        region.bounds = None;
        region.retained.take();
        region.published = None;
        self.published = None;
    }

    pub(super) fn remove(&mut self, root: NodeHandle) {
        let Some(cell) = self.owners.remove(&root) else {
            return;
        };
        if let Some(region) = self.regions.get_mut(&cell) {
            region.steady.remove(&root);
            region.faders.remove(&root);
            region.bounds = None;
            region.retained.take();
            region.published = None;
            self.published = None;
            if region.steady.is_empty() && region.faders.is_empty() {
                self.regions.remove(&cell);
            }
        }
    }

    pub(super) fn publish(
        &mut self,
        scene: &mut Scene,
        exterior: &ExteriorGate,
        visibility_epoch: u64,
        eye: Vec3,
    ) {
        let selection = match exterior {
            ExteriorGate::Open => Selection::Uniform(true),
            ExteriorGate::Windows(windows) if windows.is_empty() => Selection::Uniform(false),
            ExteriorGate::Windows(_) => Selection::Windows(visibility_epoch),
        };
        let eye = Vec2::new(eye.x, eye.z);
        if self.published == Some((selection, eye)) {
            return;
        }
        for region in self.regions.values_mut() {
            region.publish(scene, exterior, selection, eye);
        }
        self.published = Some((selection, eye));
    }

    pub(super) fn retained(
        &self,
        scene: &Scene,
        assets: &AssetServer,
        origin: Vec3,
        lights: &Arc<SourceLightBindings>,
        frustum: &myth::scene::camera::Frustum,
    ) -> Vec<(Cell, super::RetainedRegionParts)> {
        self.regions
            .iter()
            .filter_map(|(&cell, region)| {
                if matches!(region.retained.get(), Some(None)) {
                    return None;
                }
                let distance = region.visible_distance(origin, frustum);
                // Cold cells first acquire a geometry owner when they enter a view.
                // An already resident cell keeps its bake while offscreen or faded.
                let cached = if distance.is_some() {
                    region.retained.get_or_init(|| RetainedCell::from_region(region, assets))
                } else {
                    region.retained.get()?
                };
                let retained = cached.as_ref()?;
                let states = distance.and_then(|d| {
                    retained.visible_states(region, d, scene, assets, origin, lights, frustum)
                });
                Some((cell, super::RetainedRegionParts {
                    shared: retained.shared.clone(),
                    states,
                }))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ModelMaterialContract, RenderSubmesh, WowSurfaceMaterial};
    use super::*;
    use menilla_assets::source_wmo_portal::Frustum;
    use myth::prelude::{Mat4, Node};
    use myth::resources::{AlphaMode, Geometry, Material, Mesh};

    fn part(scene: &mut Scene, assets: &AssetServer, x: f32) -> OutdoorPart {
        let center = Vec3::new(x, 0., 0.);
        let source = Arc::new(RenderSubmesh::default());
        let surface = WowSurfaceMaterial::from_contract(&ModelMaterialContract::from_mesh(
            &source,
            Default::default(),
        ));
        let material = assets.materials.add(Material::new_custom(surface));
        let geometry = assets.geometries.add(Geometry::new());
        let node = scene.add_mesh(Mesh::new(geometry, material));
        OutdoorPart {
            node,
            bound: Aabb::from_min_max(center - Vec3::splat(0.1), center + Vec3::splat(0.1)),
            source: Arc::new(PublishedModelBatch::new(source, 0)),
            material,
            geometry,
            geometry_epoch: None,
            geometry_bound: None,
            texture: None,
            gx_material: Default::default(),
            constant: ConstantPart {
                visible: true,
                alpha: 1.,
                instance_rgb: None,
            },
        }
    }

    #[test]
    fn placement_fade_keeps_both_leaves_current_across_variant_and_material_changes() {
        use crate::runtime::source_zfill::DepthPrimes;
        use menilla_assets::model_lighting::{LIGHT_HEADER_ROWS, ModelLightHeader};
        use menilla_assets::source_order_metadata::Batch;
        let assets = AssetServer::new();
        let mut scene = Scene::new();
        let mut regions = OutdoorRegions::default();
        let mut publisher = menilla_assets::source_light_gpu::SourceLightPublisher::new();
        let lights = publisher.bindings();
        let slot = lights.placement_alphas.allocate();
        let root = scene.add_node(Node::new());
        let parts = [part(&mut scene, &assets, 0.), part(&mut scene, &assets, 1.)];
        let handles = [parts[0].material, parts[1].material];
        let nodes = [parts[0].node, parts[1].node];
        for part in &parts {
            let material = WowSurfaceMaterial::from_contract(&part.source.materials.steady)
                .with_source_lighting(lights.clone());
            assert!(material.bind_placement_alpha(&slot));
            assets.materials.insert_ready(part.material, Material::new_custom(material));
        }
        regions.insert(root, Affine3A::IDENTITY, Vec3::ZERO, 1., ShadeSelector::Matte,
            Vec::from(parts), &assets, Some(slot));
        let mut primes = DepthPrimes::default();
        let batches = nodes.map(|node| Batch {
            node, order: Default::default(), pivot: Vec3::ZERO, instance: 1, primes_depth: true,
        });
        let header = ModelLightHeader { rows: [[0.; 4]; LIGHT_HEADER_ROWS] };
        let mut publish = |regions: &mut OutdoorRegions, scene: &mut Scene, distance| {
            regions.publish(scene, &ExteriorGate::Open, 1, Vec3::X * distance);
            publisher.publish_prepacked_frame(&header, &[]).unwrap();
            primes.sync(scene, &assets, batches, true);
            let alpha = doodad_fade(1., distance);
            for (node, handle) in nodes.into_iter().zip(handles) {
                assert_eq!(scene.mesh(node).unwrap().material, handle);
                assert_eq!(primes.material(node).is_some(), alpha > 0. && alpha < 1.);
            }
        };
        let observed = |handle| {
            let asset = assets.materials.get(handle).unwrap();
            let surface = asset.as_custom::<WowSurfaceMaterial>().unwrap();
            (surface.effective_instance().w, surface.instance().w, surface.settings().alpha_mode,
                surface.publication_gate().idle_revision().unwrap())
        };
        publish(&mut regions, &mut scene, 0.);
        assert_eq!(observed(handles[0]).2, AlphaMode::Opaque);
        publish(&mut regions, &mut scene, 113.5);
        let mid = handles.map(observed);
        assert!(mid.iter().all(|&(effective, base, mode, _)|
            effective == 0.5 && base == 1. && mode == AlphaMode::Blend));
        publish(&mut regions, &mut scene, 115.);
        for (index, handle) in handles.into_iter().enumerate() {
            let (value, base, _, revision) = observed(handle);
            assert_eq!(value, doodad_fade(1., 115.));
            assert_eq!(base, 1.);
            assert_eq!(revision, mid[index].3);
        }
        // An independent same-handle replacement has no claim on this slot.
        assets.materials.insert_ready(handles[1], Material::new_custom(WowSurfaceMaterial::default()));
        publish(&mut regions, &mut scene, 116.);
        assert_eq!(observed(handles[1]).0, doodad_fade(1., 116.));
        assert_eq!(observed(handles[1]).1, observed(handles[1]).0);
        publish(&mut regions, &mut scene, 150.);
        assert!(nodes.iter().all(|&node| !scene.node(node).unwrap().visible));
        assert!(handles.iter().all(|&handle| observed(handle).0 == 0.));
        publish(&mut regions, &mut scene, 0.);
        assert!(nodes.iter().all(|&node| scene.node(node).unwrap().visible));
        assert!(handles.iter().all(|&handle| observed(handle).0 == 1. &&
            observed(handle).2 == AlphaMode::Opaque));
    }

    #[test]
    fn selecting_a_region_preserves_the_doorway_test_for_each_source_part() {
        let mut scene = Scene::new();
        let assets = AssetServer::new();
        let root = scene.add_node(Node::new());
        let inside = part(&mut scene, &assets, -10.);
        let outside = part(&mut scene, &assets, 10.);
        let (a, b) = (inside.node, outside.node);
        let mut regions = OutdoorRegions::default();
        let absolute = Affine3A::from_translation(Vec3::X * 10.);
        regions.insert(
            root,
            absolute,
            Vec3::X * 10.,
            10.,
            ShadeSelector::Matte,
            vec![inside, outside],
            &assets,
            None,
        );
        let gate = ExteriorGate::Windows(vec![Frustum::from_clip_from_world(&Mat4::IDENTITY)]);
        regions.publish(&mut scene, &gate, 1, Vec3::ZERO);
        assert!(scene.node(a).unwrap().visible);
        assert!(!scene.node(b).unwrap().visible);
        assert!(scene.node(root).unwrap().visible);

        let closed = ExteriorGate::Windows(Vec::new());
        regions.publish(&mut scene, &closed, 2, Vec3::ZERO);
        let other = scene.add_node(Node::new());
        let leaf = part(&mut scene, &assets, 0.);
        let (node, handle) = (leaf.node, leaf.material);
        regions.insert(
            other,
            Affine3A::IDENTITY,
            Vec3::ZERO,
            1.,
            ShadeSelector::Shaded,
            vec![leaf],
            &assets,
            None,
        );
        regions.publish(&mut scene, &closed, 2, Vec3::ZERO);
        assert!(!scene.node(node).unwrap().visible);
        regions.remove(root);
        assert!(!regions.contains(root));
        assert_eq!(regions.len(), 1);

        let open = ExteriorGate::Open;
        let material = assets.materials.get(handle).unwrap();
        let surface = material.as_custom::<WowSurfaceMaterial>().unwrap();
        assert_eq!(
            surface.uniforms().sun_scale.x,
            ShadeSelector::Shaded.value()
        );
        regions.publish(&mut scene, &open, 3, Vec3::X * 150.);
        assert!(!scene.node(node).unwrap().visible);
        assert_eq!(surface.uniforms().instance.w, 0.);
        let frustum = myth::scene::camera::Frustum::from_matrix(Mat4::IDENTITY);
        let lights = menilla_assets::source_light_gpu::SourceLightPublisher::new().bindings();
        assert!(regions.retained(&scene, &assets, Vec3::ZERO, &lights, &frustum).is_empty());
        assert!(regions.regions[&(0, 0)].retained.get().is_none());
        regions.publish(&mut scene, &open, 3, Vec3::X * 113.5);
        assert!(scene.node(node).unwrap().visible);
        assert_eq!(surface.uniforms().instance.w, 0.5);
        assert_eq!(surface.settings().alpha_mode, AlphaMode::Blend);
        assert!(surface.settings().depth_write);
        regions.publish(&mut scene, &open, 3, Vec3::ZERO);
        assert_eq!(surface.uniforms().instance.w, 1.);
        assert!(surface.settings().depth_write);
        assert!(!scene.node(a).unwrap().visible);
        assert!(regions.retained(&scene, &assets, Vec3::X * 100., &lights, &frustum).is_empty());
        assert!(regions.regions[&(0, 0)].retained.get().is_none());
        assert!(regions.retained(&scene, &assets, Vec3::ZERO, &lights, &frustum).is_empty());
        assert!(regions.regions[&(0, 0)].retained.get().is_some());
        regions.remove(other);
        assert!(regions.regions.is_empty());
    }
}
