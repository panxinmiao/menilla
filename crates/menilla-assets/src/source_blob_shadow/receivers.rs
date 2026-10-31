//! GroundDecalSurface backend: original raw terrain and WMO walking triangles.
//! The BVH is an adapter broad phase only; it does not filter or modify faces.
use super::{decal::clip_to_frame, DecalFrame, DecalVertex};
use benilla_formats::environment::RegionEnvironment;
use glam::{Quat, Vec3};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug)]
pub(super) struct Bounds3 {
    min: Vec3,
    max: Vec3,
}
impl Bounds3 {
    pub fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }
    fn triangle(t: &[Vec3; 3]) -> Self {
        Self {
            min: t[0].min(t[1]).min(t[2]),
            max: t[0].max(t[1]).max(t[2]),
        }
    }
    fn union(self, b: Self) -> Self {
        Self {
            min: self.min.min(b.min),
            max: self.max.max(b.max),
        }
    }
    fn intersects(self, b: Self) -> bool {
        self.min.cmple(b.max).all() && self.max.cmpge(b.min).all()
    }
}
struct BvhNode {
    bounds: Bounds3,
    kind: BvhKind,
}
enum BvhKind {
    Leaf(Vec<usize>),
    Branch(Box<BvhNode>, Box<BvhNode>),
}
impl BvhNode {
    fn build(faces: &[[Vec3; 3]], mut ids: Vec<usize>) -> Self {
        let bounds = ids
            .iter()
            .map(|&i| Bounds3::triangle(&faces[i]))
            .reduce(Bounds3::union)
            .unwrap();
        let kind = if ids.len() <= 8 {
            BvhKind::Leaf(ids)
        } else {
            let span = bounds.max - bounds.min;
            let axis = if span.x >= span.y && span.x >= span.z {
                0
            } else if span.y >= span.z {
                1
            } else {
                2
            };
            ids.sort_by(|&a, &b| {
                let center = |i: usize| {
                    let t = Bounds3::triangle(&faces[i]);
                    (t.min[axis] + t.max[axis]) * 0.5
                };
                center(a).total_cmp(&center(b)).then(a.cmp(&b))
            });
            let right = ids.split_off(ids.len() / 2);
            BvhKind::Branch(
                Box::new(Self::build(faces, ids)),
                Box::new(Self::build(faces, right)),
            )
        };
        Self { bounds, kind }
    }
    fn query(&self, bounds: Bounds3, out: &mut Vec<usize>) {
        if !self.bounds.intersects(bounds) {
            return;
        }
        match &self.kind {
            BvhKind::Leaf(ids) => out.extend_from_slice(ids),
            BvhKind::Branch(a, b) => {
                a.query(bounds, out);
                b.query(bounds, out)
            }
        }
    }
}
struct Surface {
    faces: Vec<[Vec3; 3]>,
    bvh: BvhNode,
}
/// Build once per resident world, with one surface per nonempty ADT tile or
/// WMO placement. Liquid/camera-only/M2/fence geometry never enters this index.
pub struct SourceDecalReceivers {
    surfaces: Vec<Surface>,
    triangles: usize,
}
impl SourceDecalReceivers {
    pub fn from_environment(raw: &RegionEnvironment) -> anyhow::Result<Self> {
        raw.validate_transport()?;
        if let Some(m) = raw.missing.iter().find(|m| m.required) {
            anyhow::bail!(
                "decal receivers unavailable: {} ({})",
                m.source_path,
                m.reason
            )
        }
        let mut tiles = HashMap::<[i32; 2], usize>::new();
        let mut surfaces = Vec::<Vec<[Vec3; 3]>>::new();
        for chunk in &raw.terrain {
            let next = surfaces.len();
            let index = *tiles.entry(chunk.tile).or_insert_with(|| {
                surfaces.push(Vec::new());
                next
            });
            for tri in chunk.indices.chunks_exact(3) {
                surfaces[index].push(std::array::from_fn(|i| {
                    axes(chunk.positions[tri[i] as usize])
                }));
            }
        }
        for placement in &raw.wmo_placements {
            let model = &raw.wmo_models[placement.model as usize];
            let t = placement.transform;
            let rotation = Quat::from_array(t.rotation);
            let scale = Vec3::from(t.scale);
            let translation = Vec3::from(t.translation);
            let mut faces = Vec::new();
            for group in model.groups.iter().flatten() {
                for tri in &group.walking_triangles {
                    faces.push(tri.map(|p| rotation * (scale * axes(p)) + translation));
                }
            }
            surfaces.push(faces);
        }
        Ok(Self::from_surfaces(surfaces))
    }
    /// Explicit host-provided, already-qualified world-space collider faces.
    /// Empty surfaces match the source's no-collider spawn gate and are omitted.
    pub fn from_surfaces(surfaces: Vec<Vec<[Vec3; 3]>>) -> Self {
        let mut triangles = 0;
        let surfaces = surfaces
            .into_iter()
            .filter(|faces| !faces.is_empty())
            .map(|faces| {
                triangles += faces.len();
                let bvh = BvhNode::build(&faces, (0..faces.len()).collect());
                Surface { faces, bvh }
            })
            .collect();
        Self {
            surfaces,
            triangles,
        }
    }
    pub fn receiver_count(&self) -> usize {
        self.surfaces.len()
    }
    pub fn triangle_count(&self) -> usize {
        self.triangles
    }
    /// All authored ADT/WMO receiver faces overlapping a horizontal box.
    /// The caller's source projection slab performs the vertical clip.
    pub fn triangles_in_rect(&self, min: glam::Vec2, max: glam::Vec2) -> Vec<[[f32; 3]; 3]> {
        if !min.is_finite() || !max.is_finite() || min.x > max.x || min.y > max.y {
            return Vec::new();
        }
        let bounds = Bounds3 {
            min: Vec3::new(min.x, f32::NEG_INFINITY, min.y),
            max: Vec3::new(max.x, f32::INFINITY, max.y),
        };
        let mut out = Vec::new();
        let mut candidates = Vec::new();
        for surface in &self.surfaces {
            candidates.clear();
            surface.bvh.query(bounds, &mut candidates);
            candidates.sort_unstable();
            for &i in &candidates {
                let tri = surface.faces[i];
                if Bounds3::triangle(&tri).intersects(bounds) {
                    out.push(tri.map(|p| p.to_array()));
                }
            }
        }
        out
    }
    pub fn project(
        &self,
        out: &mut Vec<DecalVertex>,
        frame: &DecalFrame,
        alpha: impl Fn(Vec3) -> f32,
        uv: impl Fn(f32, f32) -> [f32; 2],
    ) -> bool {
        let gather = frame.gather_aabb();
        if frame.max_x - frame.min_x <= 0. || frame.max_z - frame.min_z <= 0. {
            return false;
        }
        let start = out.len();
        let mut candidates = Vec::new();
        for surface in &self.surfaces {
            candidates.clear();
            surface.bvh.query(gather, &mut candidates);
            // Stable source triangle identity; the source BVH never promises a
            // face traversal order. No semantic filtering beyond AABB overlap.
            candidates.sort_unstable();
            for &i in &candidates {
                let tri = surface.faces[i];
                if !Bounds3::triangle(&tri).intersects(gather) {
                    continue;
                }
                let (poly, n) = clip_to_frame(tri, frame);
                if n < 3 {
                    continue;
                }
                let vert = |p: Vec3| {
                    let (u, v) = frame.in_frame(p);
                    let a = alpha(Vec3::new(u, p.y - frame.center.y, v));
                    DecalVertex {
                        position: p.to_array(),
                        uv: uv(u, v),
                        color: [1., 1., 1., a],
                    }
                };
                for k in 1..n - 1 {
                    out.push(vert(poly[0]));
                    out.push(vert(poly[k]));
                    out.push(vert(poly[k + 1]));
                }
            }
        }
        out.len() > start
    }
}
fn axes(p: [f32; 3]) -> Vec3 {
    Vec3::new(-p[1], p[2], -p[0])
}

#[cfg(test)]
mod rect_tests {
    use super::*;
    #[test]
    fn receiver_box_retains_other_storeys_and_vertical_step_faces() {
        let low = [
            Vec3::new(0., 0., 0.),
            Vec3::new(0., 0., 1.),
            Vec3::new(1., 0., 0.),
        ];
        let high = low.map(|p| p + Vec3::Y * 3.);
        let step = [
            Vec3::new(0., 0., 0.),
            Vec3::new(0., 3., 0.),
            Vec3::new(1., 0., 0.),
        ];
        let source = SourceDecalReceivers::from_surfaces(vec![vec![low, high, step]]);
        assert_eq!(
            source.triangles_in_rect(glam::Vec2::ZERO, glam::Vec2::ONE),
            vec![
                low.map(|p| p.to_array()),
                high.map(|p| p.to_array()),
                step.map(|p| p.to_array())
            ]
        );
        assert!(source
            .triangles_in_rect(glam::Vec2::splat(4.), glam::Vec2::splat(5.))
            .is_empty());
    }
}
