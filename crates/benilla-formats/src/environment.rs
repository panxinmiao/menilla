//! Raw environment input transport for the source camera/room/liquid algorithms.
//!
//! These records contain no renderer handles or inferred room classifications.
//! Geometry stays in authored WoW yards; only placement SRT uses source render
//! axes (-WoW Y, WoW Z, -WoW X), with absolute world translation.

use crate::{
    FootprintTris, LiquidMesh, WmoDoodad, WmoDoodadSet, WmoFog, WmoGroupInfo, WmoLight,
    WmoPortalInfo, WmoPortalRef,
};

/// Same-build environment schema, including raw MCSH/MOLT/MOLR/MODD/footprints.
/// Receivers reject older versions rather than assuming omitted lighting is empty.
pub const REGION_ENVIRONMENT_VERSION: u32 = 5;

pub type Triangle = [[f32; 3]; 3];

/// Identity of a particular resident placement, never a model path/group number.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct PlacementId(pub u64);

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct SourceTransform {
    pub translation: [f32; 3],
    /// Source-render quaternion in x, y, z, w order.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

/// Direct fields of pinned benilla-assets::WmoGroupNav, without asset handles.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct WmoGroupNav {
    pub flags: u32,
    pub bbox_min: [f32; 3],
    pub bbox_max: [f32; 3],
    pub ref_start: u16,
    pub ref_count: u16,
    pub area_table_id: u32,
    pub fog_indices: [u8; 4],
    pub group_liquid: u32,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct WmoEnvironmentGroup {
    pub nav: WmoGroupNav,
    pub bounds: Option<WmoGroupInfo>,
    pub walking_triangles: Vec<Triangle>,
    pub camera_only_triangles: Vec<Triangle>,
    /// Raw MOLR indices into the root MOLT table; no nearest-light inference.
    pub light_refs: Vec<u16>,
    /// Raw MODR indices into the root MODD table, including source repetitions.
    pub doodad_refs: Vec<u16>,
    /// Render faces/MOCV/MOPY for source entity light-attach; not collision faces.
    pub footprint: Option<FootprintTris>,
    /// Authored model-local MLIQ, retaining the wet grid and kind.
    pub liquid: Option<LiquidMesh>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct WmoEnvironmentModel {
    pub source_path: String,
    /// Raw MOSB model path from the source root, normalized by its parser.
    /// None means the loaded root has no skybox; never an unavailable root.
    pub skybox: Option<String>,
    /// Root MOMT diffColor, indexed by MLIQ materialId for interior water.
    pub material_diff_colors: Vec<[f32; 3]>,
    /// Root MOMT ground_type (+0x20), indexed by the winning MOPY face material.
    /// This is a TerrainType DBC id, not its SoundID and not an inferred texture.
    pub material_ground_types: Vec<u32>,
    pub wmo_id: u32,
    /// Exactly the root group count. Missing groups keep their original slot.
    pub groups: Vec<Option<WmoEnvironmentGroup>>,
    pub portal_vertices: Vec<[f32; 3]>,
    pub portal_infos: Vec<WmoPortalInfo>,
    pub portal_refs: Vec<WmoPortalRef>,
    pub fogs: Vec<WmoFog>,
    /// Authored MOLT, in WMO-local WoW coordinates, without intensity conversion.
    pub lights: Vec<WmoLight>,
    /// Full root MODD/MODS records, including definitions not presently drawn.
    pub doodads: Vec<WmoDoodad>,
    pub doodad_sets: Vec<WmoDoodadSet>,
    /// First MODR-referring group per MODD, used for its lighting MOLR list.
    pub doodad_owner: Vec<Option<u16>>,
    /// Every MODR-referring group per MODD, used for visibility/interior class.
    pub doodad_groups: Vec<Vec<u16>>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct WmoPlacement {
    pub id: PlacementId,
    /// Index into RegionEnvironment::wmo_models; models are stored once.
    pub model: u32,
    pub name_set: u16,
    pub transform: SourceTransform,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct TerrainGeometry {
    pub source_path: String,
    /// Streamed ADT key, preserving the source world_to_tile lookup.
    pub tile: [i32; 2],
    /// Authored absolute WoW coordinates, without WMO floor overlays.
    pub positions: Vec<[f32; 3]>,
    /// Original terrain triangles, preserving source holes and order.
    pub indices: Vec<u32>,
    /// Original MCNK 2x2-cell hole bitmap; needed by the 145-vertex fan probe.
    pub holes: u16,
    /// Original decoded MCSH: None means absent; Some is exactly 64x64 bytes.
    /// A present all-zero map remains distinct from an absent source chunk.
    pub shadow: Option<Vec<u8>>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct AdtLiquid {
    pub source_path: String,
    /// Authored MCLQ in absolute WoW coordinates.
    pub mesh: LiquidMesh,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct MissingEnvironmentInput {
    pub source_path: String,
    pub reason: String,
    /// False for skips the pinned loader itself permits (e.g. unreadable group).
    /// True when no trustworthy environment query can be made from this payload.
    pub required: bool,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct RegionEnvironment {
    pub terrain: Vec<TerrainGeometry>,
    pub wmo_models: Vec<WmoEnvironmentModel>,
    pub wmo_placements: Vec<WmoPlacement>,
    pub adt_liquids: Vec<AdtLiquid>,
    /// Missing source evidence. Permitted source skips are distinct from failed extraction.
    pub missing: Vec<MissingEnvironmentInput>,
}

impl RegionEnvironment {
    /// Structural transport checks only. No normalizing, clamping, room inference,
    /// portal repair or rejection of the source's missing-MOGI infinity sentinel.
    pub fn validate_transport(&self) -> anyhow::Result<()> {
        use anyhow::ensure;
        const MAX_ELEMENTS: usize = 16 * 1024 * 1024;
        let finite3 = |v: &[f32; 3]| v.iter().all(|n| n.is_finite());
        let bounds_ok = |lo: &[f32; 3], hi: &[f32; 3]| {
            (finite3(lo) && finite3(hi) && (0..3).all(|i| lo[i] <= hi[i]))
                || (*lo == [f32::INFINITY; 3] && *hi == [f32::NEG_INFINITY; 3])
        };
        ensure!(self.terrain.len() <= 65536, "too many terrain chunks");
        ensure!(self.wmo_models.len() <= 65536, "too many WMO models");
        ensure!(
            self.wmo_placements.len() <= 1_048_576,
            "too many WMO placements"
        );
        for chunk in &self.terrain {
            ensure!(
                chunk.shadow.as_ref().is_none_or(|s| s.len() == 64 * 64),
                "invalid MCSH byte count"
            );
            ensure!(
                chunk.positions.len() <= MAX_ELEMENTS && chunk.indices.len() <= MAX_ELEMENTS,
                "terrain geometry too large"
            );
            ensure!(
                chunk.positions.iter().all(finite3),
                "non-finite terrain position"
            );
            ensure!(
                chunk.indices.len().is_multiple_of(3)
                    && chunk
                        .indices
                        .iter()
                        .all(|&i| (i as usize) < chunk.positions.len()),
                "invalid terrain indices"
            );
        }
        let mut identities = std::collections::HashSet::new();
        for p in &self.wmo_placements {
            ensure!(
                (p.model as usize) < self.wmo_models.len(),
                "placement model out of range"
            );
            ensure!(identities.insert(p.id), "duplicate placement identity");
            let t = p.transform;
            ensure!(
                finite3(&t.translation)
                    && finite3(&t.scale)
                    && t.rotation.iter().all(|x| x.is_finite()),
                "non-finite placement SRT"
            );
            ensure!(
                t.scale.iter().all(|x| *x != 0.0) && t.rotation.iter().any(|x| *x != 0.0),
                "non-invertible placement SRT"
            );
        }
        for model in &self.wmo_models {
            ensure!(
                model.material_ground_types.len() <= 65536,
                "too many MOMT ground types"
            );
            ensure!(
                model.material_diff_colors.len() <= 65536
                    && model.material_diff_colors.iter().all(finite3),
                "invalid MOMT diffuse colors"
            );
            ensure!(
                model.groups.len() <= 65536
                    && model.portal_infos.len() <= 65536
                    && model.portal_vertices.len() <= MAX_ELEMENTS
                    && model.portal_refs.len() <= MAX_ELEMENTS
                    && model.lights.len() <= MAX_ELEMENTS
                    && model.doodads.len() <= MAX_ELEMENTS
                    && model.doodad_sets.len() <= MAX_ELEMENTS,
                "WMO dimensions exceed transport limits"
            );
            ensure!(
                model.doodad_owner.len() == model.doodads.len()
                    && model.doodad_groups.len() == model.doodads.len(),
                "MODD ownership is not index-parallel"
            );
            for (owner, groups) in model.doodad_owner.iter().zip(&model.doodad_groups) {
                ensure!(
                    groups.len() <= model.groups.len()
                        && groups.iter().all(|&i| usize::from(i) < model.groups.len())
                        && owner.is_none_or(|i| usize::from(i) < model.groups.len()),
                    "MODD derived ownership outside fixed group slots"
                );
            }
            for light in &model.lights {
                ensure!(
                    finite3(&light.position)
                        && finite3(&light.color)
                        && [
                            light.intensity,
                            light.attenuation_start,
                            light.attenuation_end
                        ]
                        .iter()
                        .all(|x| x.is_finite()),
                    "non-finite MOLT record"
                );
            }
            for doodad in &model.doodads {
                ensure!(
                    finite3(&doodad.position)
                        && doodad.orientation.iter().all(|x| x.is_finite())
                        && doodad.scale.is_finite(),
                    "non-finite MODD record"
                );
            }
            ensure!(
                model.portal_vertices.iter().all(finite3)
                    && model
                        .portal_infos
                        .iter()
                        .all(|p| p.plane.iter().all(|x| x.is_finite())),
                "non-finite WMO portals"
            );
            // Dangling portal indices/polygon spans are safe source misses: do not repair them.
            for g in model.groups.iter().flatten() {
                // Source consumers bounds-check raw dangling MOLR/MODR indices.
                // Preserve these values and duplicates instead of repairing them.
                ensure!(
                    g.light_refs.len() <= MAX_ELEMENTS && g.doodad_refs.len() <= MAX_ELEMENTS,
                    "WMO reference list too large"
                );
                if let Some(fp) = &g.footprint {
                    ensure!(
                        fp.positions.len() <= MAX_ELEMENTS && fp.indices.len() <= MAX_ELEMENTS,
                        "WMO footprint too large"
                    );
                    ensure!(
                        fp.positions.iter().all(finite3)
                            && fp.indices.len().is_multiple_of(3)
                            && fp.mocv.len() == fp.positions.len()
                            && fp.mopy_flags.len() == fp.indices.len() / 3
                            && fp.mopy_material.len() == fp.indices.len() / 3,
                        "invalid WMO footprint streams"
                    );
                }
                ensure!(
                    bounds_ok(&g.nav.bbox_min, &g.nav.bbox_max),
                    "invalid WMO nav bounds"
                );
                // The source clamps ref end, but slicing panics when start itself is past EOF.
                ensure!(
                    usize::from(g.nav.ref_start) <= model.portal_refs.len(),
                    "WMO portal ref start past EOF"
                );
                if let Some(b) = g.bounds {
                    ensure!(
                        bounds_ok(&b.bbox_min, &b.bbox_max),
                        "invalid WMO group bounds"
                    );
                }
                for tris in [&g.walking_triangles, &g.camera_only_triangles] {
                    ensure!(
                        tris.len() <= MAX_ELEMENTS && tris.iter().flatten().all(finite3),
                        "invalid WMO collision triangles"
                    );
                }
                if let Some(mesh) = &g.liquid {
                    validate_liquid(mesh)?;
                }
            }
            for fog in &model.fogs {
                ensure!(
                    finite3(&fog.pos)
                        && [
                            fog.radius_inner,
                            fog.radius_outer,
                            fog.fog_end,
                            fog.fog_start_scalar,
                            fog.uw_fog_end,
                            fog.uw_fog_start_scalar
                        ]
                        .iter()
                        .all(|x| x.is_finite()),
                    "non-finite WMO fog"
                );
            }
        }
        for liquid in &self.adt_liquids {
            validate_liquid(&liquid.mesh)?;
        }
        Ok(())
    }
}

fn validate_liquid(mesh: &LiquidMesh) -> anyhow::Result<()> {
    use anyhow::ensure;
    let [cols, rows] = mesh.grid.map(|n| n as usize);
    ensure!(
        cols <= 16384 && rows <= 16384,
        "liquid grid dimensions too large"
    );
    let vertices = cols
        .checked_mul(rows)
        .ok_or_else(|| anyhow::anyhow!("liquid grid overflow"))?;
    ensure!(
        vertices <= 16 * 1024 * 1024 && mesh.positions.len() == vertices,
        "liquid vertex count mismatch"
    );
    let cells = cols.saturating_sub(1) * rows.saturating_sub(1);
    ensure!(
        mesh.wet.len() == cells && mesh.shared.len() == cells,
        "liquid cell count mismatch"
    );
    ensure!(
        mesh.positions.iter().flatten().all(|v| v.is_finite()),
        "non-finite liquid position"
    );
    ensure!(
        mesh.indices.len().is_multiple_of(3)
            && mesh.indices.iter().all(|&i| (i as usize) < vertices),
        "invalid liquid indices"
    );
    ensure!(
        mesh.uvs.len() == vertices
            && mesh.depths.len() == vertices
            && mesh.uvs.iter().flatten().all(|v| v.is_finite())
            && mesh.depths.iter().all(|v| v.is_finite()),
        "invalid liquid attributes"
    );
    Ok(())
}
