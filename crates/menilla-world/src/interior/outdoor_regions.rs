//! Map-owned rigid MDDF placements. Their ordinary mesh leaves keep their own
//! material, shadow and pick identity. Regions publish exterior visibility
//! and advance newly placed doodads until their ground lighting settles.
use super::{
    Aabb, Affine3A, AssetServer, ExteriorGate, GroundShade, MaterialHandle, NodeHandle,
    PreparedEnvironment, Scene, ShadeResolve, Vec3, WowSurfaceMaterial,
};
use menilla_assets::static_gx::CELL_SIZE;
use std::collections::{BTreeMap, HashMap};

type Cell = (i32, i32);

struct Placement {
    absolute: Affine3A,
    parts: Vec<(NodeHandle, Aabb)>,
}

#[derive(Default)]
struct Region {
    placements: HashMap<NodeHandle, Placement>,
    bounds: Option<Aabb>,
    uniform: Option<bool>,
}

impl Region {
    fn bounds(&mut self) -> Aabb {
        *self.bounds.get_or_insert_with(|| {
            let mut min = Vec3::splat(f32::INFINITY);
            let mut max = Vec3::splat(f32::NEG_INFINITY);
            for p in self.placements.values() {
                let basis = &p.absolute.matrix3;
                for (_, local) in &p.parts {
                    let center = p.absolute.transform_point3a(local.center);
                    let extent = basis.x_axis.abs() * local.half_extents.x
                        + basis.y_axis.abs() * local.half_extents.y
                        + basis.z_axis.abs() * local.half_extents.z;
                    min = min.min((center - extent).into());
                    max = max.max((center + extent).into());
                }
            }
            // Keep the broad phase conservative through world-space rounding.
            let padding = (min.abs().max(max.abs()) + Vec3::ONE) * (8. * f32::EPSILON);
            Aabb::from_min_max(min - padding, max + padding)
        })
    }

    fn publish(&mut self, scene: &mut Scene, exterior: &ExteriorGate, mut uniform: Option<bool>) {
        if uniform.is_none() {
            let bounds = self.bounds();
            if !exterior.admits(&Affine3A::IDENTITY, Some(&bounds)) {
                uniform = Some(false);
            } else if let ExteriorGate::Windows(windows) = exterior {
                let inside_window = windows.iter().any(|window| {
                    window.half_spaces.iter().all(|plane| {
                        let distance = plane.normal_d().dot(bounds.center.extend(1.0));
                        distance > plane.normal().abs().dot(bounds.half_extents)
                    })
                });
                if inside_window {
                    uniform = Some(true);
                }
            }
        }
        if uniform.is_some() && self.uniform == uniform {
            return;
        }
        for placement in self.placements.values() {
            for &(node, ref local) in &placement.parts {
                let visible =
                    uniform.unwrap_or_else(|| exterior.admits(&placement.absolute, Some(local)));
                scene.edit_node(node).set_visible(visible);
            }
        }
        self.uniform = uniform;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Selection {
    Uniform(bool),
    Windows(u64),
}

#[derive(Default)]
pub(super) struct OutdoorRegions {
    regions: HashMap<Cell, Region>,
    owners: HashMap<NodeHandle, Cell>,
    ground_ramps: BTreeMap<NodeHandle, GroundRamp>,
    published: Option<Selection>,
}

struct GroundRamp {
    assets: AssetServer,
    materials: Vec<MaterialHandle>,
    position: Vec3,
    shade: GroundShade,
}

impl GroundRamp {
    fn advance(&mut self, environment: &PreparedEnvironment, dt: f32) -> bool {
        let before = self.shade.byte();
        let shade = self.shade.advance(self.position, dt, || {
            ShadeResolve::Ready(
                environment
                    .sample_ground_shadow(self.position)
                    .unwrap_or(false),
            )
        });
        if shade != before {
            for handle in &self.materials {
                if let Some(material) = self.assets.materials.get(*handle) {
                    if let Some(surface) = material.as_custom::<WowSurfaceMaterial>() {
                        surface.set_source_tag(u32::from(shade) << 6);
                    }
                }
            }
        }
        self.shade.ramps_settled()
    }
}

impl OutdoorRegions {
    pub(super) fn len(&self) -> usize {
        self.owners.len()
    }

    pub(super) fn contains(&self, root: NodeHandle) -> bool {
        self.owners.contains_key(&root)
    }

    #[cfg(test)]
    pub(super) fn pending_ground_ramps(&self) -> usize {
        self.ground_ramps.len()
    }

    pub(super) fn insert(
        &mut self,
        root: NodeHandle,
        absolute: Affine3A,
        parts: Vec<(NodeHandle, Aabb)>,
        materials: Vec<MaterialHandle>,
        assets: &AssetServer,
    ) {
        debug_assert!(!parts.is_empty());
        self.remove(root);
        let cell = (
            (absolute.translation.x / CELL_SIZE).floor() as i32,
            (absolute.translation.z / CELL_SIZE).floor() as i32,
        );
        self.owners.insert(root, cell);
        self.ground_ramps.insert(
            root,
            GroundRamp {
                assets: assets.clone(),
                materials,
                position: absolute.translation.into(),
                shade: GroundShade::default(),
            },
        );
        let region = self.regions.entry(cell).or_default();
        region
            .placements
            .insert(root, Placement { absolute, parts });
        region.bounds = None;
        region.uniform = None;
        self.published = None;
    }

    pub(super) fn remove(&mut self, root: NodeHandle) {
        let Some(cell) = self.owners.remove(&root) else {
            return;
        };
        self.ground_ramps.remove(&root);
        if let Some(region) = self.regions.get_mut(&cell) {
            region.placements.remove(&root);
            region.bounds = None;
            if region.placements.is_empty() {
                self.regions.remove(&cell);
            }
        }
    }

    pub(super) fn publish(
        &mut self,
        scene: &mut Scene,
        exterior: &ExteriorGate,
        visibility_epoch: u64,
        environment: &PreparedEnvironment,
        dt: f32,
    ) {
        let uniform = match exterior {
            ExteriorGate::Open => Some(true),
            ExteriorGate::Windows(windows) if windows.is_empty() => Some(false),
            ExteriorGate::Windows(_) => None,
        };
        let selection = uniform.map_or(Selection::Windows(visibility_epoch), Selection::Uniform);
        if self.published != Some(selection) {
            for region in self.regions.values_mut() {
                region.publish(scene, exterior, uniform);
            }
            self.published = Some(selection);
        }
        self.ground_ramps
            .retain(|_, ramp| !ramp.advance(environment, dt));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use menilla_assets::source_wmo_portal::Frustum;
    use myth::prelude::{Mat4, Node};

    #[test]
    fn selecting_a_region_preserves_the_doorway_test_for_each_source_part() {
        let mut scene = Scene::new();
        let root = scene.add_node(Node::new());
        let inside = scene.add_node(Node::new());
        let outside = scene.add_node(Node::new());
        let part = |x| {
            let center = Vec3::new(x, 0., 0.);
            Aabb::from_min_max(center - Vec3::splat(0.1), center + Vec3::splat(0.1))
        };
        let mut regions = OutdoorRegions::default();
        let assets = AssetServer::new();
        let environment = PreparedEnvironment::new(Default::default()).unwrap();
        let absolute = Affine3A::from_translation(Vec3::X * 10.);
        regions.insert(
            root,
            absolute,
            vec![(inside, part(-10.)), (outside, part(10.))],
            vec![],
            &assets,
        );
        let gate = ExteriorGate::Windows(vec![Frustum::from_clip_from_world(&Mat4::IDENTITY)]);
        regions.publish(&mut scene, &gate, 1, &environment, 0.);
        assert!(scene.node(inside).unwrap().visible);
        assert!(!scene.node(outside).unwrap().visible);
        assert!(scene.node(root).unwrap().visible);

        let closed = ExteriorGate::Windows(Vec::new());
        regions.publish(&mut scene, &closed, 2, &environment, 0.);
        let other = scene.add_node(Node::new());
        let leaf = scene.add_node(Node::new());
        regions.insert(
            other,
            Affine3A::IDENTITY,
            vec![(leaf, part(0.))],
            vec![],
            &assets,
        );
        regions.publish(&mut scene, &closed, 2, &environment, 0.);
        assert!(!scene.node(leaf).unwrap().visible);
        regions.remove(root);
        assert!(!regions.contains(root));
        assert_eq!(regions.len(), 1);
        regions.publish(&mut scene, &ExteriorGate::Open, 3, &environment, 1.);
        assert_eq!(regions.pending_ground_ramps(), 0);
        assert!(scene.node(leaf).unwrap().visible);
        assert!(!scene.node(inside).unwrap().visible);
    }
}
