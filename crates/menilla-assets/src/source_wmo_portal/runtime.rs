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
pub use audio::{AudioEnvironmentFrame, UnitSurface, WmoInteriorKeys};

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

pub struct PreparedEnvironment {
    raw: Arc<RegionEnvironment>,
    models: Vec<WmoModel>,
    instances: Vec<(PlacementId, WmoPortalInstance)>,
    liquids: Vec<WaterChunkInfo>,
    terrain: super::terrain::TerrainIndex,
    footprints: Vec<super::lighting::FootprintIndex>,
}

impl PreparedEnvironment {
    /// Shared resident grids; surface feedback borrows the same wet cells as the source queries.
    pub fn liquid_surfaces(&self) -> &[WaterChunkInfo] {
        &self.liquids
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
        source_liquid::surfaces_at(self.liquids.iter(), wow, claim)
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
        for l in &raw.adt_liquids {
            liquids.push(source_liquid::wet_footprint(
                &l.mesh,
                &PlacementTransform::IDENTITY,
                LiquidSource::AdtChunk,
            ));
        }
        // Retain the host's supplied placement order (the importer currently
        // uses stable MODF IDs). The source camera's first-claiming-placement
        // rule is preserved; this does not claim identical Bevy spawn order.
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

    /// Read-only faces-only body room query. The source compares all eligible
    /// placements, distinct from its first-claiming camera-PVS procedure.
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
            let terrain_local = terrain_z.map(|z| terrain_z_local(&local_from_world, eye_world, z));
            let mut tap = SeedTap::default();
            let mut fresh = compute_pvs_traced(
                model,
                eye_local,
                terrain_local,
                &query.clip_from_world,
                &inst.world_from_local,
                &mut tap,
            );
            inst.visible = fresh.visible;
            inst.interior_fog = fresh.interior_fog;
            if claim.is_none() {
                if let Some(gi) = tap.in_group {
                    if model
                        .group_nav
                        .get(gi)
                        .is_some_and(|n| n.flags & EXTERIOR == 0)
                    {
                        fog = [Some(gi), tap.across]
                            .into_iter()
                            .flatten()
                            .find_map(|g| {
                                model
                                    .group_nav
                                    .get(g)
                                    .filter(|n| n.flags & (EXTERIOR | EXTERIOR_LIT) == 0)
                            })
                            .and_then(|n| {
                                crate::source_wmo_fog::select_wmo_fog(
                                    &model.fogs,
                                    n.fog_indices,
                                    eye_local,
                                )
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
                        windows = Some(std::mem::take(&mut fresh.windows));
                    }
                }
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

pub struct SourceGroundQuery {
    // Immutable earlier audiences, retaining their source enumeration precedence.
    base: Option<Arc<SourceGroundQuery>>,
    raw: Arc<RegionEnvironment>,
    terrain: super::terrain::TerrainIndex,
    triangles: Vec<[[f32; 3]; 3]>,
    grid: Option<ColumnGrid>,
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
            grid,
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
            grid,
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
    pub fn cast_down(&self, origin: Vec3, max_drop: f32) -> Option<f32> {
        self.cast_hit(origin, max_drop).map(|hit| hit.height)
    }
    pub fn cast_hit(&self, origin: Vec3, max_drop: f32) -> Option<GroundHit> {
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
        let mut consider = |i: usize| {
            if let Some((height, normal)) =
                super::terrain::triangle_sample(&self.triangles[i], wow).filter(|hit| valid(hit.0))
            {
                if best.is_none_or(|old| height > old.height) {
                    best = Some(GroundHit { height, normal });
                }
            }
        };
        if let Some(grid) = &self.grid {
            for i in grid.candidates(wow[0], wow[1]) {
                consider(i);
            }
        } else {
            for i in 0..self.triangles.len() {
                consider(i);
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
        let input = Arc::new(raw());
        let mut old = PreparedEnvironment::new(input.clone()).unwrap();
        old.instances[0].1.liquid_visited[0] = true;
        let mut rebuilt = PreparedEnvironment::new(input).unwrap();
        rebuilt.inherit_liquid_visits(&old);
        assert!(rebuilt.instances[0].1.liquid_visited[0]);
        rebuilt.reset_liquid_visits(PlacementId(7));
        assert!(!rebuilt.instances[0].1.liquid_visited[0]);
        assert_eq!(
            rebuilt.instances[0].1.name_set, 23,
            "raw nameSet is not a doodadSet"
        );
    }
}
