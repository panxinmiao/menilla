//! Thin host adapter around the source camera systems. Prepared data is resident;
//! camera/room/liquid verdicts are calculated from one same-frame camera query.

use super::body::LightAttach;
use super::*;
use crate::environment_data::RegionEnvironment;
use crate::model_lighting::WmoFogTarget;
use crate::source_liquid::{
    self, CameraProjection, EyeLiquid, LiquidClaim, LiquidSource, PlacementTransform,
    WaterChunkInfo, WmoPool,
};
use glam::Quat;

mod audio;
mod liquid_index;
pub use audio::{AudioEnvironmentFrame, UnitSurface, WmoInteriorKeys};
use liquid_index::LiquidIndex;

#[derive(Clone, Copy, Debug)]
pub struct CameraQuery {
    /// Absolute WoW coordinates; never battlefield-local or avatar feet.
    pub eye_wow: [f32; 3],
    /// Actual source-render camera rotation, without replacing yaw/pitch.
    pub rotation: Quat,
    /// Actual unjittered view-projection for absolute source-render world axes.
    pub clip_from_world: Mat4,
    pub projection: CameraProjection,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InteriorClaim {
    pub room: WmoRoom,
    pub exterior_visible: bool,
}

#[derive(Clone, Debug)]
pub struct PlacementPvs {
    pub id: PlacementId,
    pub visible: Vec<bool>,
    pub interior_fog: Vec<bool>,
    pub liquid_visited: Vec<bool>,
    pub iters: u32,
}

#[derive(Clone, Debug)]
pub struct CameraVerdict {
    pub claim: Option<InteriorClaim>,
    pub fog: Option<WmoFogTarget>,
    pub liquid: EyeLiquid,
    pub windows: ExteriorWindows,
    pub placements: Vec<PlacementPvs>,
    pub terrain_z: Option<f32>,
}

/// The resident authoring identity used by effects that can outlive a liquid list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FoamSurfaceId {
    /// An MCLQ chunk's lattice origin and liquid class.
    Terrain([u32; 3], u8),
    Wmo(PlacementId, u16),
}

pub struct PreparedEnvironment {
    raw: Arc<RegionEnvironment>,
    models: Vec<WmoModel>,
    instances: Vec<(PlacementId, WmoPortalInstance)>,
    liquids: Vec<WaterChunkInfo>,
    foam_keys: Vec<Option<FoamSurfaceId>>,
    liquid_sound_nibbles: Vec<u8>,
    liquid_index: LiquidIndex,
    terrain: super::terrain::TerrainIndex,
    footprints: Vec<super::lighting::FootprintIndex>,
}

impl PreparedEnvironment {
    /// Shared resident grids; surface feedback borrows the same wet cells as the source queries.
    pub fn liquid_surfaces(&self) -> &[WaterChunkInfo] {
        &self.liquids
    }
    /// Aligned with the same current liquid grids used by the camera and mover.
    pub fn foam_keys(&self) -> &[Option<FoamSurfaceId>] {
        &self.foam_keys
    }

    /// Residency rebuilds preserve the source ever-visited water latch for
    /// unchanged placements; removing and recreating an identity starts fresh.
    pub fn inherit_liquid_visits(&mut self, previous: &Self) {
        for (id, instance) in &mut self.instances {
            if let Some((_, old)) = previous.instances.iter().find(|(old, _)| old == id) {
                for (visit, old) in instance.liquid_visited.iter_mut().zip(&old.liquid_visited) {
                    *visit |= *old;
                }
            }
        }
    }
    pub fn reset_liquid_visits(&mut self, id: PlacementId) {
        if let Some((_, instance)) = self
            .instances
            .iter_mut()
            .find(|(placement, _)| *placement == id)
        {
            instance.liquid_visited.fill(false);
        }
    }
    pub fn signed_liquid_height(
        &self,
        point_absolute_render: Vec3,
        claim: LiquidClaim,
    ) -> Option<f32> {
        let wow = render_to_wow(point_absolute_render);
        let candidates = self.liquid_index.over(wow[0], wow[1]);
        let count = candidates.map_or(self.liquids.len(), <[usize]>::len);
        let liquids = (0..count)
            .map(|i| &self.liquids[candidates.map_or(i, |indices| indices[i])]);
        source_liquid::surfaces_at(liquids, wow, claim)
            .map(|z| wow[2] - z)
            .min_by(|a, b| a.abs().total_cmp(&b.abs()))
    }
    pub fn new(raw: Arc<RegionEnvironment>) -> anyhow::Result<Self> {
        use anyhow::ensure;
        raw.validate_transport()?;
        if let Some(missing) = raw.missing.iter().find(|m| m.required) {
            anyhow::bail!(
                "required environment input unavailable: {} ({})",
                missing.source_path,
                missing.reason
            );
        }
        let mut models = Vec::with_capacity(raw.wmo_models.len());
        for m in &raw.wmo_models {
            // The importer retains source-permitted unreadable groups as complete
            // placeholder slots. None indicates a transport/extraction omission.
            ensure!(
                m.groups.iter().all(Option::is_some),
                "required WMO group slot unavailable in {}",
                m.source_path
            );
            let group_collision_tris: Vec<_> = m
                .groups
                .iter()
                .flatten()
                .map(|g| g.walking_triangles.clone())
                .collect();
            let (group_collision_bounds, collision_bounds) =
                collision_tri_bounds(&group_collision_tris);
            let group_collision_grids = collision_tri_grids(&group_collision_tris);
            models.push(WmoModel {
                wmo_id: m.wmo_id,
                portal_vertices: m.portal_vertices.clone(),
                portal_infos: m.portal_infos.clone(),
                portal_refs: m.portal_refs.clone(),
                group_nav: m.groups.iter().flatten().map(|g| g.nav).collect(),
                fogs: m.fogs.clone(),
                group_collision_tris,
                group_camera_only_tris: m
                    .groups
                    .iter()
                    .flatten()
                    .map(|g| g.camera_only_triangles.clone())
                    .collect(),
                group_collision_bounds,
                group_collision_grids,
                collision_bounds,
            });
        }
        let mut instances = Vec::new();
        let mut liquids = Vec::new();
        let mut foam_keys = Vec::new();
        let mut liquid_sound_nibbles = Vec::new();
        for l in &raw.adt_liquids {
            liquid_sound_nibbles.push(l.mesh.sound_nibble);
            foam_keys.push(l.mesh.positions.first().map(|p| {
                FoamSurfaceId::Terrain(p.map(f32::to_bits), l.mesh.kind as u8)
            }));
            liquids.push(source_liquid::wet_footprint(
                &l.mesh,
                &PlacementTransform::IDENTITY,
                LiquidSource::AdtChunk,
            ));
        }
        // Retain the placement order for equal-depth face and portal ties.
        for p in &raw.wmo_placements {
            let m = &models[p.model as usize];
            let authored = &raw.wmo_models[p.model as usize];
            let transform = PlacementTransform {
                translation: Vec3::from_array(p.transform.translation),
                rotation: Quat::from_array(p.transform.rotation),
                scale: Vec3::from_array(p.transform.scale),
            };
            let world_from_local = Affine3A::from_scale_rotation_translation(
                transform.scale,
                transform.rotation,
                transform.translation,
            );
            let has_portals = !m.portal_refs.is_empty() && !m.portal_infos.is_empty();
            // Pinned terrain_stream/spawn: portal graph OR WMOArea identity.
            let has_instance = has_portals || m.wmo_id != 0;
            for (gi, g) in authored.groups.iter().enumerate() {
                let g = g.as_ref().expect("validated fixed group slot");
                if let Some(liquid) = &g.liquid {
                    let owner = has_instance.then_some(WmoRoom {
                        instance: p.id,
                        group: gi as u16,
                    });
                    let pool = WmoPool::new(owner, &transform, g.bounds.as_ref());
                    liquid_sound_nibbles.push(liquid.sound_nibble);
                    foam_keys.push(Some(FoamSurfaceId::Wmo(p.id, gi as u16)));
                    liquids.push(source_liquid::wet_footprint(
                        liquid,
                        &transform,
                        LiquidSource::WmoGroup(pool),
                    ));
                }
            }
            if has_instance {
                let groups = m.group_nav.len();
                instances.push((
                    p.id,
                    WmoPortalInstance {
                        model: p.model,
                        world_from_local,
                        name_set: p.name_set,
                        visible: vec![true; groups],
                        interior_fog: vec![false; groups],
                        liquid_visited: vec![false; groups],
                        flooded: m
                            .group_nav
                            .iter()
                            .map(|g| {
                                (g.group_liquid != benilla_formats::NO_GROUP_LIQUID)
                                    .then(|| {
                                        benilla_formats::LiquidKind::from_nibble(
                                            (g.group_liquid & 0xf) as u8,
                                        )
                                    })
                                    .flatten()
                            })
                            .collect(),
                    },
                ));
            }
        }
        let terrain = super::terrain::TerrainIndex::new(&raw.terrain);
        let liquid_index = LiquidIndex::new(&liquids);
        let footprints = raw
            .wmo_models
            .iter()
            .map(super::lighting::FootprintIndex::new)
            .collect();
        Ok(Self {
            raw,
            models,
            instances,
            liquids,
            foam_keys,
            liquid_sound_nibbles,
            liquid_index,
            terrain,
            footprints,
        })
    }

    pub fn source(&self) -> &RegionEnvironment {
        &self.raw
    }

    /// Immutable residency identity, without retaining terrain bytes in query caches.
    pub fn source_identity(&self) -> std::sync::Weak<RegionEnvironment> {
        Arc::downgrade(&self.raw)
    }

    /// Unit-subject liquid lookup shared by the movement-camera water corridor.
    /// An unsampled body has Unknown ownership and never inherits camera room.
    pub fn sample_body_liquid(
        &self,
        feet_absolute_render: Vec3,
        unit: Option<super::body::UnitRoomClaim>,
    ) -> anyhow::Result<Option<source_liquid::LiquidHit>> {
        anyhow::ensure!(
            feet_absolute_render.is_finite(),
            "invalid unit liquid origin"
        );
        let claim = match unit {
            None => LiquidClaim::Unknown,
            Some(unit) => match unit.room() {
                None => LiquidClaim::Outdoors,
                Some(room) => LiquidClaim::Inside {
                    room,
                    flooded: self
                        .instances
                        .iter()
                        .find(|(id, _)| *id == room.instance)
                        .and_then(|(_, i)| i.flooded.get(room.group as usize).copied())
                        .flatten(),
                },
            },
        };
        Ok(source_liquid::liquid_at(
            self.liquids.iter(),
            render_to_wow(feet_absolute_render),
            claim,
        ))
    }

    /// The original ADT 145-vertex fan/holes probe, over raw terrain only.
    pub fn terrain_height_under(&self, eye_wow: [f32; 3]) -> Option<f32> {
        self.terrain.height_at(&self.raw.terrain, eye_wow)
    }

    /// Source MCSH origin lookup. This environment is fully prepared; callers
    /// with a decoding package retain ShadeResolve::Pending outside this API.
    pub fn sample_ground_shadow(&self, absolute_render: Vec3) -> anyhow::Result<bool> {
        anyhow::ensure!(absolute_render.is_finite(), "invalid shade origin");
        Ok(self
            .terrain
            .shadow_at(&self.raw.terrain, render_to_wow(absolute_render)))
    }

    /// Entity light attach, distinct from the body's 0x8 room claim. The
    /// source lighting fork is 0x48 and the footprint is the render mesh.
    pub fn sample_entity_light(
        &self,
        anchor_absolute_render: Vec3,
        attach: super::lighting::LightAttach,
    ) -> anyhow::Result<(super::lighting::IndoorVerdict, Option<WmoRoom>)> {
        anyhow::ensure!(
            anchor_absolute_render.is_finite(),
            "invalid entity light anchor"
        );
        let terrain = |probe: Vec3| self.terrain_height_under(render_to_wow(probe));
        Ok(super::lighting::indoor_verdict_at(
            &self.models,
            &self.raw.wmo_models,
            &self.footprints,
            &self.instances,
            &terrain,
            anchor_absolute_render,
            attach,
        ))
    }

    /// Read-only faces-only body probe. The render camera also tests portal crossings.
    pub fn sample_body_room(
        &self,
        world_from_local: &Affine3A,
        body_bound: Option<&Aabb>,
        previous: Option<&super::body::UnitRoomClaim>,
        generation: u32,
    ) -> anyhow::Result<super::body::UnitRoomClaim> {
        anyhow::ensure!(
            world_from_local.is_finite(),
            "invalid source body transform"
        );
        if let Some(bound) = body_bound {
            anyhow::ensure!(
                bound.center.is_finite()
                    && bound.half_extents.is_finite()
                    && bound.half_extents.cmpge(glam::Vec3A::ZERO).all(),
                "invalid source body bound"
            );
        }
        let pos = Vec3::from(world_from_local.translation);
        if let Some(previous) = previous.filter(|p| p.reusable(pos, generation)) {
            return Ok(*previous);
        }
        let reach = super::body::room_probe_reach(world_from_local, body_bound);
        let terrain = |probe: Vec3| self.terrain_height_under(render_to_wow(probe));
        let room = super::body::room_at(&self.models, &self.instances, &terrain, pos, reach);
        Ok(super::body::UnitRoomClaim::sampled(room, pos, generation))
    }

    pub(super) fn body_model(&self, id: PlacementId) -> Option<&WmoModel> {
        self.instances
            .iter()
            .find(|(instance, _)| *instance == id)
            .and_then(|(_, inst)| self.models.get(inst.model as usize))
    }

    /// The render driver has one containing map object (0x6821f0 / 0x6be250).
    /// A nearer exterior hit clears the interior and still limits later placements.
    fn camera_seeds(&self, eye: Vec3, terrain: Option<f32>) -> Option<(PlacementId, DownRaySeeds)> {
        let cast = |detail: bool| {
            let mut winner = None;
            let mut depth_world = None;
            for (id, inst) in &self.instances {
                let model = &self.models[inst.model as usize];
                if model.portal_refs.is_empty() || model.portal_infos.is_empty() {
                    continue;
                }
                let inverse = inst.world_from_local.inverse();
                let local_eye = render_to_wow(inverse.transform_point3(eye));
                // MODF is rigid. A scaled dynamic placement must race in world yards too.
                let scale = inst.world_from_local.matrix3.y_axis.length();
                let shared = depth_world.map(|depth: f32| depth / scale);
                let (seeds, depth) = if detail {
                    seed::detail_seed(model, local_eye, shared)
                } else {
                    let local_terrain = terrain.map(|z| terrain_z_local(&inverse, eye, z));
                    seed::scored_seed(model, local_eye, local_terrain, shared, false)
                };
                if let Some(depth) = depth {
                    depth_world = Some(depth * scale);
                    winner = Some((*id, seeds));
                }
            }
            winner
        };
        cast(false).or_else(|| {
            if terrain.is_none_or(|z| z > eye.y) {
                cast(true)
            } else {
                None
            }
        })
    }

    pub fn sample(&mut self, query: CameraQuery) -> anyhow::Result<CameraVerdict> {
        use anyhow::ensure;
        ensure!(
            query.eye_wow.iter().all(|x| x.is_finite())
                && query.rotation.is_finite()
                && query.clip_from_world.is_finite(),
            "non-finite actual camera input"
        );
        if let CameraProjection::Perspective {
            fov_y,
            aspect,
            near,
        } = query.projection
        {
            ensure!(
                fov_y.is_finite()
                    && fov_y > 0.
                    && fov_y < std::f32::consts::PI
                    && aspect.is_finite()
                    && aspect > 0.
                    && near.is_finite()
                    && near > 0.,
                "invalid camera projection"
            );
        }
        let eye_world = wow_to_render(query.eye_wow);
        let terrain_z = self.terrain_height_under(query.eye_wow);
        let mut fog = None;
        let mut claim = None;
        let mut windows = None;
        let containing = self.camera_seeds(eye_world, terrain_z);
        let mut placements = Vec::with_capacity(self.instances.len());
        for (id, inst) in &mut self.instances {
            let model = &self.models[inst.model as usize];
            let groups = model.group_nav.len();
            // Exact source bypass: no portal graph never claims the camera,
            // never uses interior fog and does not update liquid_visited.
            if model.portal_refs.is_empty() || model.portal_infos.is_empty() {
                inst.visible.fill(true);
                inst.interior_fog.fill(false);
                placements.push(PlacementPvs {
                    id: *id,
                    visible: inst.visible.clone(),
                    interior_fog: inst.interior_fog.clone(),
                    liquid_visited: inst.liquid_visited.clone(),
                    iters: 0,
                });
                continue;
            }
            let local_from_world = inst.world_from_local.inverse();
            let eye_local = render_to_wow(local_from_world.transform_point3(eye_world));
            let seeds = containing
                .filter(|(winner, _)| winner == id)
                .map_or(DownRaySeeds::default(), |(_, seeds)| seeds);
            let fresh = flood_from_seeds(
                model,
                eye_local,
                seeds,
                &query.clip_from_world,
                &inst.world_from_local,
                &mut (),
            );
            inst.visible = fresh.visible;
            inst.interior_fog = fresh.interior_fog;
            if let Some(gi) = seeds.in_group {
                fog = [Some(gi), seeds.across]
                    .into_iter()
                    .flatten()
                    .find_map(|g| {
                        model
                            .group_nav
                            .get(g)
                            .filter(|n| n.flags & (EXTERIOR | EXTERIOR_LIT) == 0)
                    })
                    .and_then(|n| {
                        crate::source_wmo_fog::select_wmo_fog(&model.fogs, n.fog_indices, eye_local)
                    });
                claim = Some(InteriorClaim {
                    room: WmoRoom {
                        instance: *id,
                        group: gi as u16,
                    },
                    exterior_visible: model
                        .group_nav
                        .iter()
                        .zip(&inst.visible)
                        .any(|(n, v)| *v && n.flags & 0x148 != 0),
                });
                windows = Some(fresh.windows);
            }
            for g in 0..groups {
                if inst.visible.get(g).copied().unwrap_or(false) && !inst.liquid_visited[g] {
                    inst.liquid_visited[g] = true;
                }
            }
            placements.push(PlacementPvs {
                id: *id,
                visible: inst.visible.clone(),
                interior_fog: inst.interior_fog.clone(),
                liquid_visited: inst.liquid_visited.clone(),
                iters: fresh.iters,
            });
        }
        // This is Outdoors only AFTER a complete source camera query found no
        // claiming room. Missing data/camera errors return before this point.
        let liquid_claim = match claim {
            Some(InteriorClaim { room, .. }) => {
                let flooded = self
                    .instances
                    .iter()
                    .find(|(id, _)| *id == room.instance)
                    .and_then(|(_, i)| i.flooded.get(room.group as usize).copied())
                    .flatten();
                LiquidClaim::Inside { room, flooded }
            }
            None => LiquidClaim::Outdoors,
        };
        let liquid = source_liquid::detect_submersion(
            self.liquids.iter(),
            source_liquid::CameraProbe {
                eye_wow: query.eye_wow,
                rotation: query.rotation,
                projection: query.projection,
            },
            liquid_claim,
        );
        Ok(CameraVerdict {
            claim,
            fog,
            liquid,
            windows: windows.map_or(ExteriorWindows::Unrestricted, ExteriorWindows::Windows),
            placements,
            terrain_z,
        })
    }
}

/// Immutable source walking collision query shared by weather and emitters.
/// Camera/room PVS never clips a physical downward ray.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroundHit {
    /// Absolute source-render Y; hosts rebase the height once at their seam.
    pub height: f32,
    pub normal: Vec3,
}

/// Reusable local faces for a positioned physical ground collider. Faces stay
/// in source enumeration order, including across separately admitted branches.
pub struct PreparedGroundPiece {
    faces: Box<[[Vec3; 3]]>,
    tree: Option<GroundFaceNode>,
}

impl PreparedGroundPiece {
    pub fn new(faces: &[[Vec3; 3]]) -> Self {
        Self {
            faces: faces.into(),
            tree: (!faces.is_empty()).then(|| GroundFaceNode::build(faces, 0)),
        }
    }

    pub fn transformed_faces(&self, pose: Affine3A) -> impl Iterator<Item = [Vec3; 3]> + '_ {
        self.faces
            .iter()
            .map(move |face| face.map(|point| pose.transform_point3(point)))
    }
}

#[derive(Clone, Copy)]
struct GroundBounds {
    min: Vec3,
    max: Vec3,
}

impl GroundBounds {
    fn faces(faces: &[[Vec3; 3]]) -> Option<Self> {
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for &point in faces.iter().flatten() {
            if !point.is_finite() {
                return None;
            }
            min = min.min(point);
            max = max.max(point);
        }
        Some(Self { min, max })
    }

    fn union(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    fn columns(self, pose: Affine3A) -> Option<([f32; 2], [f32; 2])> {
        // Use the same affine evaluation as the narrow phase. Extremal
        // corners enclose all faces for yaw, pitch and roll alike.
        let mut min = [f32::INFINITY; 2];
        let mut max = [f32::NEG_INFINITY; 2];
        for x in [self.min.x, self.max.x] {
            for y in [self.min.y, self.max.y] {
                for z in [self.min.z, self.max.z] {
                    let point = pose.transform_point3(Vec3::new(x, y, z));
                    if !point.is_finite() {
                        return None;
                    }
                    min[0] = min[0].min(point.x);
                    min[1] = min[1].min(point.z);
                    max[0] = max[0].max(point.x);
                    max[1] = max[1].max(point.z);
                }
            }
        }
        // Keep face-edge rounding in the narrow phase. Height/reach tests
        // also stay there, since interpolated Y can round near a limit.
        for axis in 0..2 {
            let slop = 8. * f32::EPSILON * min[axis].abs().max(max[axis].abs()).max(1.);
            min[axis] -= slop;
            max[axis] += slop;
        }
        Some((min, max))
    }
}

fn ground_column_admits(bounds: Option<([f32; 2], [f32; 2])>, point: Vec3) -> bool {
    bounds.is_none_or(|(min, max)| {
        point.x >= min[0] && point.x <= max[0] && point.z >= min[1] && point.z <= max[1]
    })
}

struct GroundFaceNode {
    bounds: Option<GroundBounds>,
    faces: std::ops::Range<usize>,
    children: Option<Box<[GroundFaceNode; 2]>>,
}

impl GroundFaceNode {
    fn build(faces: &[[Vec3; 3]], start: usize) -> Self {
        let (bounds, children) = if faces.len() > 16 {
            // Contiguous child spans retain canonical face order without
            // sorting or allocating temporary candidate lists on a query.
            let middle = faces.len() / 2;
            let left = Self::build(&faces[..middle], start);
            let right = Self::build(&faces[middle..], start + middle);
            let bounds = left.bounds.zip(right.bounds).map(|(a, b)| a.union(b));
            (bounds, Some(Box::new([left, right])))
        } else {
            (GroundBounds::faces(faces), None)
        };
        Self {
            bounds,
            faces: start..start + faces.len(),
            children,
        }
    }

    fn visit_admitted(
        &self,
        faces: &[[Vec3; 3]],
        pose: Affine3A,
        origin: Vec3,
        consider: &mut impl FnMut(&[[f32; 3]; 3]),
    ) {
        if let Some(children) = &self.children {
            for child in children.iter() {
                if ground_column_admits(child.bounds.and_then(|b| b.columns(pose)), origin) {
                    child.visit_admitted(faces, pose, origin, consider);
                }
            }
            return;
        }
        for face in &faces[self.faces.clone()] {
            consider(&face.map(|point| render_to_wow(pose.transform_point3(point))));
        }
    }
}

struct PositionedGroundPiece {
    piece: Arc<PreparedGroundPiece>,
    pose: Affine3A,
    columns: Option<([f32; 2], [f32; 2])>,
}

pub struct SourceGroundQuery {
    // Immutable earlier audiences, retaining their source enumeration precedence.
    base: Option<Arc<SourceGroundQuery>>,
    raw: Arc<RegionEnvironment>,
    terrain: super::terrain::TerrainIndex,
    triangles: Vec<[[f32; 3]; 3]>,
    // ADT is indexed separately. Only the original WMO walking prefix
    // receives decals. Physical M2 and moving-object overlays follow it.
    decal_triangles: usize,
    grid: Option<ColumnGrid>,
    positioned: Vec<PositionedGroundPiece>,
    // Preserve model/group/placement identity for the entity-outdoors query;
    // transformed flattened body hulls cannot answer a MOGP flag predicate.
    placement_models: Vec<WmoModel>,
    placement_instances: Vec<(PlacementId, WmoPortalInstance)>,
}
impl SourceGroundQuery {
    pub fn new(raw: Arc<RegionEnvironment>) -> Self {
        Self::with_body_hulls(raw, &[])
    }
    /// Additional physical M2 hulls in absolute source-render coordinates.
    /// They are body-ray participants, never decal receivers or camera-only WMO faces.
    pub fn with_body_hulls(raw: Arc<RegionEnvironment>, body_hulls: &[[Vec3; 3]]) -> Self {
        let terrain = super::terrain::TerrainIndex::new(&raw.terrain);
        let placement_models: Vec<_> = raw
            .wmo_models
            .iter()
            .map(|model| {
                let group_collision_tris: Vec<_> = model
                    .groups
                    .iter()
                    .flatten()
                    .map(|group| group.walking_triangles.clone())
                    .collect();
                let (group_collision_bounds, collision_bounds) =
                    collision_tri_bounds(&group_collision_tris);
                let group_collision_grids = collision_tri_grids(&group_collision_tris);
                WmoModel {
                    wmo_id: model.wmo_id,
                    group_nav: model
                        .groups
                        .iter()
                        .flatten()
                        .map(|group| group.nav)
                        .collect(),
                    group_collision_tris,
                    group_collision_bounds,
                    group_collision_grids,
                    collision_bounds,
                    ..Default::default()
                }
            })
            .collect();
        // terrain_stream/spawn installs a portal instance for a portal graph or
        // WMOArea identity. Tiny unowned WMO props never claim an entity room.
        let placement_instances = raw
            .wmo_placements
            .iter()
            .filter_map(|placement| {
                let model = raw.wmo_models.get(placement.model as usize)?;
                if model.wmo_id == 0
                    && (model.portal_refs.is_empty() || model.portal_infos.is_empty())
                {
                    return None;
                }
                let transform = placement.transform;
                Some((
                    placement.id,
                    WmoPortalInstance {
                        model: placement.model,
                        world_from_local: Affine3A::from_scale_rotation_translation(
                            Vec3::from(transform.scale),
                            Quat::from_array(transform.rotation),
                            Vec3::from(transform.translation),
                        ),
                        name_set: placement.name_set,
                        // The placement projection is read only by nearest_claim;
                        // render/PVS/liquid channels are not sampled by this query.
                        visible: vec![],
                        interior_fog: vec![],
                        liquid_visited: vec![],
                        flooded: vec![],
                    },
                ))
            })
            .collect();
        let mut triangles = Vec::new();
        for placement in &raw.wmo_placements {
            let t = placement.transform;
            let transform = Affine3A::from_scale_rotation_translation(
                Vec3::from(t.scale),
                Quat::from_array(t.rotation),
                Vec3::from(t.translation),
            );
            for group in raw.wmo_models[placement.model as usize]
                .groups
                .iter()
                .flatten()
            {
                triangles.extend(group.walking_triangles.iter().map(|tri| {
                    tri.map(|v| render_to_wow(transform.transform_point3(wow_to_render(v))))
                }));
            }
        }
        let decal_triangles = triangles.len();
        triangles.extend(body_hulls.iter().map(|tri| tri.map(render_to_wow)));
        let grid = ColumnGrid::build(triangles.len(), |i| {
            let tri = triangles[i];
            let lo = [
                tri.iter().map(|v| v[0]).fold(f32::INFINITY, f32::min),
                tri.iter().map(|v| v[1]).fold(f32::INFINITY, f32::min),
            ];
            let hi = [
                tri.iter().map(|v| v[0]).fold(f32::NEG_INFINITY, f32::max),
                tri.iter().map(|v| v[1]).fold(f32::NEG_INFINITY, f32::max),
            ];
            (lo, hi)
        });
        Self {
            base: None,
            raw,
            terrain,
            triangles,
            decal_triangles,
            grid,
            positioned: Vec::new(),
            placement_models,
            placement_instances,
        }
    }
    /// A new resident publication's original WMO/terrain audience. This is
    /// deliberately independent of any old object overlay in the current query.
    pub fn without_body_hulls(&self) -> Self {
        Self::new(self.raw.clone())
    }

    /// Append physical hulls after the base audiences without rebuilding their
    /// terrain/WMO indices. Equal-height contacts keep the base's normal, as
    /// the source's original strict `height > best` enumeration does.
    pub fn with_body_overlay(base: Arc<Self>, body_hulls: &[[Vec3; 3]]) -> Arc<Self> {
        if body_hulls.is_empty() {
            return base;
        }
        let triangles: Vec<_> = body_hulls
            .iter()
            .map(|tri| tri.map(render_to_wow))
            .collect();
        let grid = ColumnGrid::build(triangles.len(), |i| {
            let tri = triangles[i];
            let lo = [
                tri.iter().map(|v| v[0]).fold(f32::INFINITY, f32::min),
                tri.iter().map(|v| v[1]).fold(f32::INFINITY, f32::min),
            ];
            let hi = [
                tri.iter().map(|v| v[0]).fold(f32::NEG_INFINITY, f32::max),
                tri.iter().map(|v| v[1]).fold(f32::NEG_INFINITY, f32::max),
            ];
            (lo, hi)
        });
        Arc::new(Self {
            raw: base.raw.clone(),
            base: Some(base),
            terrain: super::terrain::TerrainIndex::new(&[]),
            triangles,
            decal_triangles: 0,
            grid,
            positioned: Vec::new(),
            placement_models: Vec::new(),
            placement_instances: Vec::new(),
        })
    }
    /// Append posed physical pieces in source order. Poses map each piece's
    /// local render coordinates to absolute source render; room/decal/terrain
    /// queries still use the base. Updating poses requires no face rebuild.
    pub fn with_positioned_body_overlay(
        base: Arc<Self>,
        pieces: impl IntoIterator<Item = (Arc<PreparedGroundPiece>, Affine3A)>,
    ) -> Arc<Self> {
        let positioned: Vec<_> = pieces
            .into_iter()
            .filter_map(|(piece, pose)| {
                let columns = piece
                    .tree
                    .as_ref()?
                    .bounds
                    .and_then(|bounds| bounds.columns(pose));
                Some(PositionedGroundPiece {
                    piece,
                    pose,
                    columns,
                })
            })
            .collect();
        if positioned.is_empty() {
            return base;
        }
        Arc::new(Self {
            raw: base.raw.clone(),
            base: Some(base),
            terrain: super::terrain::TerrainIndex::new(&[]),
            triangles: Vec::new(),
            decal_triangles: 0,
            grid: None,
            positioned,
            placement_models: Vec::new(),
            placement_instances: Vec::new(),
        })
    }

    /// Pinned631 EntityOutdoors::at / IsEntityOutdoors 0x6706f0, at the body's
    /// absolute source-render feet. Uses the global nearest faces-only down ray
    /// and terrain race; camera rooms and the lighting mask 0x48 play no part.
    pub fn entity_outdoors(&self, feet_absolute_render: Vec3) -> bool {
        if let Some(base) = &self.base {
            return base.entity_outdoors(feet_absolute_render);
        }
        let terrain = |point: Vec3| {
            self.terrain
                .sample_at(&self.raw.terrain, render_to_wow(point))
                .map(|hit| hit.0)
        };
        let placements: Vec<_> = self
            .placement_instances
            .iter()
            .map(|(id, instance)| (*id, instance))
            .collect();
        let flags = super::body::nearest_claim(
            &self.placement_models,
            &placements,
            &terrain,
            feet_absolute_render + Vec3::Y * 0.1,
            LightAttach::DownRay,
            EXTERIOR,
        )
        .map(|(claim, model, ..)| {
            model
                .group_nav
                .get(claim.group)
                .map_or(0, |group| group.flags)
        });
        // A linked interior reads GROUP_OUTDOORS_FOR_SPELLS; an exterior or
        // no linked group is outdoors. MOGP 0x2000 is irrelevant.
        flags.is_none_or(|flags| flags & EXTERIOR != 0 || flags & 0x8000 != 0)
    }
    /// The minimap location spell trace admits only authored ADT terrain.
    pub fn terrain_z(&self, x: f32, y: f32) -> Option<f32> {
        if let Some(base) = &self.base {
            return base.terrain_z(x, y);
        }
        self.terrain.height_at(&self.raw.terrain, [x, y, 100_000.])
    }

    pub fn cast_down(&self, origin: Vec3, max_drop: f32) -> Option<f32> {
        self.cast_hit(origin, max_drop).map(|hit| hit.height)
    }
    pub fn cast_hit(&self, origin: Vec3, max_drop: f32) -> Option<GroundHit> {
        self.cast_hit_in::<true>(origin, max_drop)
    }
    /// A vertical ray in the terrain/WMO decal receiver audience used by
    /// pinned entities/conform.rs. Doodad and dynamic body hulls cannot vote.
    pub fn cast_decal_hit(&self, origin: Vec3, max_drop: f32) -> Option<GroundHit> {
        if let Some(base) = &self.base {
            return base.cast_decal_hit(origin, max_drop);
        }
        self.cast_hit_in::<false>(origin, max_drop)
    }
    fn cast_hit_in<const BODY: bool>(&self, origin: Vec3, max_drop: f32) -> Option<GroundHit> {
        if !origin.is_finite() || max_drop.is_nan() || max_drop < 0. {
            return None;
        }
        let wow = render_to_wow(origin);
        let valid = |z: f32| z <= wow[2] && wow[2] - z <= max_drop;
        let mut best = match &self.base {
            Some(base) => base.cast_hit(origin, max_drop),
            None => self
                .terrain
                .sample_at(&self.raw.terrain, wow)
                .filter(|hit| valid(hit.0))
                .map(|(height, normal)| GroundHit { height, normal }),
        };
        let mut consider = |face: &[[f32; 3]; 3]| {
            // A column bin supplies candidates. Only a face that can replace
            // the current hit needs the source one-sided normal test.
            let Some(height) = benilla_formats::triangle_z_at(face, wow[0], wow[1])
                .filter(|&height| valid(height) && best.is_none_or(|old| height > old.height))
            else {
                return;
            };
            if let Some(normal) = super::terrain::down_facing_normal(face) {
                best = Some(GroundHit { height, normal });
            }
        };
        let mut consider_stored = |i: usize| {
            if BODY || i < self.decal_triangles {
                consider(&self.triangles[i]);
            }
        };
        if let Some(grid) = &self.grid {
            for i in grid.candidates(wow[0], wow[1]) {
                consider_stored(i);
            }
        } else {
            for i in 0..self.triangles.len() {
                consider_stored(i);
            }
        }
        if BODY {
            for posed in &self.positioned {
                if ground_column_admits(posed.columns, origin) {
                    if let Some(tree) = &posed.piece.tree {
                        tree.visit_admitted(&posed.piece.faces, posed.pose, origin, &mut consider);
                    }
                }
            }
        }
        best
    }
}

/// Copied from pinned wmo_portal/interior.rs, retaining the source's yaw-only
/// exactness boundary for transforming the world vertical terrain column.
pub(super) fn terrain_z_local(
    local_from_world: &Affine3A,
    eye_world: Vec3,
    terrain_wow_z: f32,
) -> f32 {
    let eye_wow = render_to_wow(eye_world);
    let surface = wow_to_render([eye_wow[0], eye_wow[1], terrain_wow_z]);
    render_to_wow(local_from_world.transform_point3(surface))[2]
}

#[cfg(test)]
mod host_tests {
    use super::*;
    use crate::environment_data::{
        SourceTransform, TerrainGeometry, WmoEnvironmentGroup, WmoEnvironmentModel, WmoPlacement,
    };
    fn raw() -> RegionEnvironment {
        let (tx, ty) = benilla_formats::world_to_tile(-0.25, -0.25);
        let model = WmoEnvironmentModel {
            source_path: "query.wmo".into(),
            skybox: None,
            material_diff_colors: vec![],
            material_ground_types: vec![],
            wmo_id: 1,
            groups: vec![Some(WmoEnvironmentGroup {
                nav: WmoGroupNav {
                    flags: 0,
                    bbox_min: [-1., -1., 0.],
                    bbox_max: [0., 0., 3.],
                    ref_start: 0,
                    ref_count: 0,
                    area_table_id: 0,
                    fog_indices: [0; 4],
                    group_liquid: benilla_formats::NO_GROUP_LIQUID,
                },
                bounds: None,
                walking_triangles: vec![[[0., 0., 3.], [-1., 0., 3.], [0., -1., 3.]]],
                camera_only_triangles: vec![],
                light_refs: vec![],
                doodad_refs: vec![],
                footprint: None,
                liquid: None,
            })],
            portal_vertices: vec![],
            portal_infos: vec![],
            portal_refs: vec![],
            fogs: vec![],
            lights: vec![],
            doodads: vec![],
            doodad_sets: vec![],
            doodad_owner: vec![],
            doodad_groups: vec![],
        };
        RegionEnvironment {
            terrain: vec![TerrainGeometry {
                source_path: "query_32_32.adt".into(),
                tile: [tx as i32, ty as i32],
                positions: vec![[0., 0., 0.], [-1., 0., 0.], [0., -1., 0.]],
                indices: vec![0, 1, 2],
                holes: 0,
                shadow: None,
            }],
            wmo_models: vec![model],
            wmo_placements: vec![WmoPlacement {
                id: PlacementId(7),
                model: 0,
                name_set: 23,
                transform: SourceTransform {
                    translation: [0.; 3],
                    rotation: [0., 0., 0., 1.],
                    scale: [1.; 3],
                },
            }],
            ..Default::default()
        }
    }
    #[test]
    fn ground_query_picks_first_walking_hit_and_respects_the_ray_segment() {
        let ground = SourceGroundQuery::new(Arc::new(raw()));
        let at = wow_to_render([-0.25, -0.25, 5.]);
        assert_eq!(ground.cast_down(at, 20.), Some(3.));
        assert_eq!(ground.cast_down(at, 1.), None);
        assert_eq!(
            ground.cast_down(wow_to_render([-0.25, -0.25, 2.]), 20.),
            Some(0.),
            "a roof above the ray origin never snaps a particle upwards"
        );
        let mut input = raw();
        input.wmo_models[0].groups[0]
            .as_mut()
            .unwrap()
            .camera_only_triangles = vec![[[0., 0., 4.5], [-1., 0., 4.5], [0., -1., 4.5]]];
        let hull = [[
            Vec3::new(0., 4., 0.),
            Vec3::new(0., 4., 1.),
            Vec3::new(1., 4., 0.),
        ]];
        let with_m2 = SourceGroundQuery::with_body_hulls(Arc::new(input.clone()), &hull);
        let hit = with_m2.cast_hit(at, 20.).unwrap();
        assert_eq!(
            hit,
            GroundHit {
                height: 4.,
                normal: Vec3::Y
            },
            "M2 body hull wins; camera-only WMO face does not participate"
        );
        assert_eq!(
            with_m2.cast_down(wow_to_render([-0.25, -0.25, 3.5]), 20.),
            Some(3.)
        );
        assert_eq!(with_m2.cast_decal_hit(at, 20.).unwrap().height, 3.);
        let overlay = SourceGroundQuery::with_body_overlay(
            Arc::new(with_m2),
            &[hull[0].map(|p| p + Vec3::Y * 0.5)],
        );
        assert_eq!(overlay.cast_down(at, 20.), Some(4.5));
        assert_eq!(overlay.cast_decal_hit(at, 20.).unwrap().height, 3.);
        let backface = [[hull[0][0], hull[0][2], hull[0][1]]];
        assert_eq!(
            SourceGroundQuery::with_body_hulls(Arc::new(input), &backface).cast_down(at, 20.),
            Some(3.),
            "source body ray ignores the hull's back face"
        );
    }
    #[test]
    fn body_overlays_keep_full_ground_height_normal_ties_and_original_entity_room_claim() {
        let raw = Arc::new(raw());
        let static_hull = [[
            Vec3::new(0., 4., 0.),
            Vec3::new(0., 4., 1.),
            Vec3::new(1., 4., 0.),
        ]];
        let base = Arc::new(SourceGroundQuery::with_body_hulls(
            raw.clone(),
            &static_hull,
        ));
        for dynamic in [
            vec![[
                Vec3::new(0., 6., 0.),
                Vec3::new(0., 6., 1.),
                Vec3::new(1., 6., 0.),
            ]],
            // Same height at (0.25,0.25), different normal: the earlier static
            // hull must win, exactly like the complete source enumeration.
            vec![[
                Vec3::new(0., 3.75, 0.),
                Vec3::new(0., 3.75, 1.),
                Vec3::new(1., 4.75, 0.),
            ]],
            vec![[
                Vec3::new(3., 6., 0.),
                Vec3::new(3., 6., 1.),
                Vec3::new(4., 6., 0.),
            ]],
            vec![],
        ] {
            let overlay = SourceGroundQuery::with_body_overlay(base.clone(), &dynamic);
            let mut all = static_hull.to_vec();
            all.extend_from_slice(&dynamic);
            let full = SourceGroundQuery::with_body_hulls(raw.clone(), &all);
            for y in [2., 3.5, 4., 5., 10.] {
                for max in [0., 1., 20., f32::INFINITY] {
                    let point = wow_to_render([-0.25, -0.25, y]);
                    assert_eq!(overlay.cast_hit(point, max), full.cast_hit(point, max));
                    assert_eq!(overlay.entity_outdoors(point), full.entity_outdoors(point));
                }
            }
            if dynamic.is_empty() {
                assert!(Arc::ptr_eq(&base, &overlay));
            }
        }
        let removed = SourceGroundQuery::with_body_overlay(base.clone(), &[]);
        assert_eq!(
            removed.cast_down(wow_to_render([-0.25, -0.25, 10.]), 20.),
            Some(4.)
        );
    }
    #[test]
    fn positioned_body_hulls_match_world_baked_faces_across_poses_and_keep_source_ties() {
        let base = Arc::new(SourceGroundQuery::new(Arc::new(raw())));
        let flat = [Vec3::ZERO, Vec3::Z * 2., Vec3::X * 2.];
        let mut faces: Vec<_> = (0..80)
            .map(|i| flat.map(|point| point + Vec3::X * (4. * (i + 1) as f32)))
            .collect();
        // The face above the real contact has the wrong winding.
        faces.push([flat[0], flat[2], flat[1]].map(|point| point + Vec3::Y));
        faces.push(flat);
        let piece = Arc::new(PreparedGroundPiece::new(&faces));
        let shifted = Affine3A::from_rotation_translation(Quat::IDENTITY, Vec3::new(1., 6., -3.));
        let tilted = Affine3A::from_rotation_translation(
            Quat::from_rotation_x(0.19)
                * Quat::from_rotation_y(0.41)
                * Quat::from_rotation_z(-0.15),
            Vec3::new(-103., 8., 27.),
        );
        for pose in [shifted, tilted] {
            let posed = SourceGroundQuery::with_positioned_body_overlay(
                base.clone(),
                [(piece.clone(), pose)],
            );
            let baked: Vec<_> = faces
                .iter()
                .map(|triangle| triangle.map(|point| pose.transform_point3(point)))
                .collect();
            let reference = SourceGroundQuery::with_body_overlay(base.clone(), &baked);
            let seat = pose.transform_point3(Vec3::new(0.4, 0., 0.3));
            assert!(reference.cast_hit(seat + Vec3::Y, 2.).is_some());
            for offset in [Vec3::ZERO, Vec3::X * 0.2, Vec3::Z * 30.] {
                for lift in [-0.5, 0., 0.5, 2.] {
                    let point = seat + offset + Vec3::Y * lift;
                    for reach in [0., 1., 10., f32::INFINITY] {
                        assert_eq!(
                            posed.cast_hit(point, reach),
                            reference.cast_hit(point, reach)
                        );
                        assert_eq!(
                            posed.cast_decal_hit(point, reach),
                            base.cast_decal_hit(point, reach),
                        );
                    }
                    assert_eq!(posed.entity_outdoors(point), base.entity_outdoors(point));
                }
            }
        }

        let slope = [
            Vec3::new(0., -0.25, 0.),
            Vec3::new(0., -0.25, 2.),
            Vec3::new(2., 1.75, 0.),
        ];
        let layered = SourceGroundQuery::with_positioned_body_overlay(
            base.clone(),
            [
                (piece, shifted),
                (Arc::new(PreparedGroundPiece::new(&[slope])), shifted),
            ],
        );
        let point = shifted.transform_point3(Vec3::new(0.25, 3., 0.25));
        assert_eq!(
            layered.cast_hit(point, 4.),
            Some(GroundHit {
                height: 6.,
                normal: Vec3::Y
            }),
            "the first piece keeps its own normal at equal height",
        );
        let empty = SourceGroundQuery::with_positioned_body_overlay(
            base.clone(),
            [(Arc::new(PreparedGroundPiece::new(&[])), shifted)],
        );
        assert!(Arc::ptr_eq(&empty, &base));
    }

    #[test]
    fn entity_outdoors_uses_body_nearest_group_spell_flag_and_exact_terrain_race() {
        let feet = wow_to_render([-0.25, -0.25, 3.]);
        for (flags, outdoors) in [
            (0, false),
            (0x8, true),
            (0x40, false),
            (0x8000, true),
            (0x2000, false),
        ] {
            let mut input = raw();
            input.wmo_models[0].groups[0].as_mut().unwrap().nav.flags = flags;
            let ground = SourceGroundQuery::new(Arc::new(input));
            assert_eq!(
                ground.entity_outdoors(feet),
                outdoors,
                "MOGP flags {flags:#x}"
            );
            assert!(
                ground.entity_outdoors(wow_to_render([40., -0.25, 3.])),
                "off the building"
            );
            assert!(
                ground.entity_outdoors(wow_to_render([-0.25, -0.25, 1004.])),
                "1000 yd ray has no upward or unbounded fallback"
            );
        }
        let mut input = raw();
        for point in &mut input.terrain[0].positions {
            point[2] = 4.;
        }
        assert!(
            SourceGroundQuery::new(Arc::new(input))
                .entity_outdoors(wow_to_render([-0.25, -0.25, 5.])),
            "strictly higher terrain wins over buried WMO floor"
        );
        let mut input = raw();
        let mut higher = input.wmo_models[0].clone();
        let group = higher.groups[0].as_mut().unwrap();
        group.nav.flags = 0x8000;
        for triangle in &mut group.walking_triangles {
            for point in triangle {
                point[2] = 4.;
            }
        }
        input.wmo_models.push(higher);
        let mut placement = input.wmo_placements[0].clone();
        placement.id = PlacementId(8);
        placement.model = 1;
        input.wmo_placements.push(placement);
        assert!(
            SourceGroundQuery::new(Arc::new(input))
                .entity_outdoors(wow_to_render([-0.25, -0.25, 5.])),
            "one global nearest claim across placements, not the first interior"
        );
    }
    #[test]
    fn water_visit_survives_rebuild_but_not_placement_recreation() {
        let liquid = |x: f32, y: f32, step: f32, z: f32| benilla_formats::LiquidMesh {
            grid: [4, 4],
            wet: (0..9).map(|cell| cell != 4).collect(),
            shared: vec![false; 9],
            positions: (0..4).flat_map(|j| (0..4).map(move |i| {
                [x + i as f32 * step, y + j as f32 * step, z]
            })).collect(),
            uvs: vec![[0.; 2]; 16],
            depths: vec![0.; 16],
            indices: vec![],
            sound_nibble: 0,
            material_id: None,
            kind: benilla_formats::LiquidKind::Still,
        };
        let mut source = raw();
        source.adt_liquids = [(5., 0.), (15., 0.), (8., 1000.)].into_iter().map(|(z, shift)| {
            crate::environment_data::AdtLiquid {
                source_path: format!("water-{z}-{shift}.adt"),
                mesh: liquid(-40. + shift, -40. + shift, 20., z),
            }
        }).collect();
        let mut empty = source.adt_liquids[0].clone();
        empty.mesh.wet.fill(false);
        source.adt_liquids.push(empty);
        source.adt_liquids.push(crate::environment_data::AdtLiquid {
            source_path: "degenerate-water.adt".into(), mesh: liquid(80., -20., 0., 6.),
        });
        let group = source.wmo_models[0].groups[0].as_mut().unwrap();
        group.liquid = Some(liquid(-40., -40., 20., 7.));
        group.bounds = Some(benilla_formats::WmoGroupInfo {
            interior: true, show_skybox: false,
            bbox_min: [-40., -40., 0.], bbox_max: [20., 20., 20.],
        });
        group.nav.group_liquid = 2; // The effect surface query has no flooded override.
        source.wmo_placements[0].transform = SourceTransform {
            translation: [50., 2., -70.],
            rotation: Quat::from_rotation_y(0.4).to_array(),
            scale: [1.5, 1., 0.75],
        };
        let mut second = source.wmo_placements[0].clone();
        second.id = PlacementId(8);
        second.transform.translation[0] += 200.;
        source.wmo_placements.push(second);
        let input = Arc::new(source);
        let mut old = PreparedEnvironment::new(input.clone()).unwrap();
        let placed = input.wmo_placements[0].transform;
        let transform = PlacementTransform {
            translation: Vec3::from_array(placed.translation),
            rotation: Quat::from_array(placed.rotation),
            scale: Vec3::from_array(placed.scale),
        };
        let mut over_wmo = render_to_wow(transform.transform_point(wow_to_render([10., 10., 7.])));
        over_wmo[2] += 1.;
        let mut under_floor = over_wmo;
        under_floor[2] = 0.;
        let cell = 100.0 / 3.0;
        let mut points = vec![
            [-40., -40., 10.], [20., 20., 10.], [-10., -10., 10.],
            [-cell, 10., 10.], [0., 0., 10.], [20.001, 20., 10.],
            [1001., 1001., 10.], [500., 500., 10.],
            over_wmo, under_floor, [80., -20., 10.],
            [f32::NAN, 0., 10.], [f32::INFINITY, 0., 10.], [1.0e20, 0., 10.],
        ];
        for surface in &old.liquids {
            if let Some([lo, hi]) = surface.xy_bounds() {
                points.extend([
                    [lo[0], lo[1], 10.], [hi[0], hi[1], 10.],
                    [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5, 10.],
                ]);
            }
        }
        for x in (-50..=110).step_by(7) {
            for y in (-50..=110).step_by(11) {
                for z in [0., 10., 20.] {
                    points.push([x as f32, y as f32, z]);
                }
            }
        }
        let claims = [
            LiquidClaim::Unknown, LiquidClaim::Outdoors,
            LiquidClaim::Inside { room: WmoRoom { instance: PlacementId(7), group: 0 }, flooded: None },
            LiquidClaim::Inside { room: WmoRoom { instance: PlacementId(7), group: 0 }, flooded: Some(benilla_formats::LiquidKind::Magma) },
            LiquidClaim::Inside { room: WmoRoom { instance: PlacementId(8), group: 0 }, flooded: None },
        ];
        let assert_full_walk = |env: &PreparedEnvironment| {
            for &point in &points {
                for &claim in &claims {
                    let expected = source_liquid::surfaces_at(env.liquids.iter(), point, claim)
                        .map(|z| point[2] - z)
                        .min_by(|a, b| a.abs().total_cmp(&b.abs()));
                    assert_eq!(
                        env.signed_liquid_height(wow_to_render(point), claim).map(f32::to_bits),
                        expected.map(f32::to_bits), "point={point:?} claim={claim:?}",
                    );
                }
            }
        };
        assert_full_walk(&old);
        let nearby = old.liquid_index.over(0., 0.).expect("normal inputs indexed");
        assert!(nearby.len() < old.liquids.len(), "fixture must actually prune surfaces");
        assert!(nearby.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(old.liquid_index.over(500., 500.), Some(&[][..]));
        assert!(old.liquid_index.over(f32::NAN, 0.).is_none());
        assert_eq!(old.signed_liquid_height(wow_to_render([-10., -10., 10.]), LiquidClaim::Outdoors), None, "dry hole inside indexed bounds");
        assert_eq!(old.signed_liquid_height(wow_to_render([80., -20., 10.]), LiquidClaim::Outdoors), Some(4.), "degenerate XY retains the source fallback");
        assert_eq!(old.signed_liquid_height(wow_to_render(over_wmo), claims[2]), Some(1.), "rotated and scaled WMO surface");
        assert_eq!(old.signed_liquid_height(wow_to_render(under_floor), claims[2]), None, "WMO floor excludes subjects below it");
        assert_eq!(old.signed_liquid_height(wow_to_render(over_wmo), claims[4]), None, "another placement cannot claim this pool");
        let tied = old.signed_liquid_height(wow_to_render([10., 10., 10.]), LiquidClaim::Outdoors);
        let original_tie = source_liquid::surfaces_at(old.liquids.iter(), [10., 10., 10.], LiquidClaim::Outdoors)
            .map(|z| 10. - z).min_by(|a, b| a.abs().total_cmp(&b.abs()));
        assert_eq!(tied.map(f32::to_bits), original_tie.map(f32::to_bits));
        assert_eq!(tied.unwrap().abs(), 5., "overlapping equal-distance surfaces");
        old.instances[0].1.liquid_visited[0] = true;
        let mut rebuilt = PreparedEnvironment::new(input.clone()).unwrap();
        rebuilt.inherit_liquid_visits(&old);
        assert!(rebuilt.instances[0].1.liquid_visited[0]);
        assert_full_walk(&rebuilt);
        rebuilt.reset_liquid_visits(PlacementId(7));
        assert!(!rebuilt.instances[0].1.liquid_visited[0]);
        assert_eq!(
            rebuilt.instances[0].1.name_set, 23,
            "raw nameSet is not a doodadSet"
        );
        let mut replacement = (*input).clone();
        for surface in &mut replacement.adt_liquids {
            for point in &mut surface.mesh.positions { point[0] += 2000.; }
        }
        replacement.wmo_placements.clear();
        let replaced = PreparedEnvironment::new(Arc::new(replacement)).unwrap();
        assert_full_walk(&replaced);
        assert_eq!(replaced.liquid_index.over(0., 0.), Some(&[][..]));
        assert_eq!(old.signed_liquid_height(wow_to_render([10., 10., 10.]), LiquidClaim::Outdoors), tied);
        for step in [1.0e7, 1.0e12] {
            let mut oversized = RegionEnvironment::default();
            oversized.adt_liquids.push(crate::environment_data::AdtLiquid {
                source_path: "large-water.adt".into(), mesh: liquid(-40., -40., step, 5.),
            });
            let oversized = PreparedEnvironment::new(Arc::new(oversized)).unwrap();
            assert!(oversized.liquid_index.over(0., 0.).is_none());
            assert_full_walk(&oversized);
        }
    }
}
