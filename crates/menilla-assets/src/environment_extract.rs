//! Backend-free extraction of the pinned benilla-assets WMO loader's query data.
//!
//! Source: benilla 7a403d0506fc4958f9aedb1f358d8032e3720240, assets/wmo.rs
//! (`WmoModelLoader::load` and `resolve_shared_liquid_cells`) and assets/coords.rs.
//! Keep authored terrain independent of the survivor movement floor projection.

use crate::environment_data::{
    AdtLiquid, MissingEnvironmentInput, PlacementId, RegionEnvironment, SourceTransform,
    TerrainGeometry, Triangle, WmoEnvironmentGroup, WmoEnvironmentModel, WmoGroupNav, WmoPlacement,
};

use benilla_formats::{
    accumulate_wmo_group_camera_only_collision, accumulate_wmo_group_collision, parse_wmo_lights,
    wmo_group_doodad_refs, wmo_group_footprint_tris, wmo_group_header, wmo_group_light_refs,
    wmo_group_liquid_mesh, wmo_root_id, ChunkMesh, LiquidMesh, WmoRoot, NO_GROUP_LIQUID,
};
use glam::{Mat3, Quat, Vec3};
use std::collections::HashMap;

/// MODF IDs occupy u32; the WDT's single global placement uses a separate namespace.
pub const GLOBAL_PLACEMENT: PlacementId = PlacementId(1_u64 << 32);

pub fn append_terrain(output: &mut RegionEnvironment, source_path: &str, chunks: &[ChunkMesh]) {
    // These names come from region_source_metadata_for, not an arbitrary file name.
    let mut suffix = source_path.trim_end_matches(".adt").rsplit('_');
    let y = suffix.next().unwrap().parse().unwrap();
    let x = suffix.next().unwrap().parse().unwrap();
    for chunk in chunks {
        output.terrain.push(TerrainGeometry {
            source_path: source_path.to_owned(),
            tile: [x, y],
            positions: chunk.positions.clone(),
            indices: chunk.indices.clone(),
            holes: chunk.holes,
            shadow: chunk.shadow.clone(),
        });
        output
            .adt_liquids
            .extend(chunk.liquids.iter().cloned().map(|mesh| AdtLiquid {
                source_path: source_path.to_owned(),
                mesh,
            }));
    }
}

pub fn model(source_path: &str, root_bytes: &[u8], root: &WmoRoot) -> WmoEnvironmentModel {
    let portals = root.portals();
    WmoEnvironmentModel {
        source_path: source_path.to_owned(),
        skybox: root.skybox().map(str::to_owned),
        material_diff_colors: root.material_diff_colors(),
        material_ground_types: root.material_ground_types(),
        wmo_id: wmo_root_id(root_bytes),
        groups: (0..root.group_count() as usize)
            .map(|gi| {
                let bounds = root.group_infos().get(gi).copied();
                let (bbox_min, bbox_max) = bounds
                    .map_or(([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]), |g| {
                        (g.bbox_min, g.bbox_max)
                    });
                // Exactly the source loader's slot before read_asset_bytes. An
                // unreadable group keeps this nav and its original group index.
                Some(WmoEnvironmentGroup {
                    nav: WmoGroupNav {
                        flags: 0,
                        bbox_min,
                        bbox_max,
                        ref_start: 0,
                        ref_count: 0,
                        area_table_id: 0,
                        fog_indices: [0; 4],
                        group_liquid: NO_GROUP_LIQUID,
                    },
                    bounds,
                    walking_triangles: Vec::new(),
                    camera_only_triangles: Vec::new(),
                    light_refs: Vec::new(),
                    doodad_refs: Vec::new(),
                    footprint: None,
                    liquid: None,
                })
            })
            .collect(),
        portal_vertices: portals.vertices.clone(),
        portal_infos: portals.infos.clone(),
        portal_refs: portals.refs.clone(),
        fogs: root.fogs().to_vec(),
        lights: parse_wmo_lights(root_bytes),
        doodads: root.doodads().to_vec(),
        doodad_sets: root.doodad_sets().to_vec(),
        doodad_owner: vec![None; root.doodads().len()],
        doodad_groups: vec![Vec::new(); root.doodads().len()],
    }
}

pub fn group(model: &mut WmoEnvironmentModel, gi: u32, bytes: &[u8]) {
    let slot = model.groups[gi as usize].as_mut().unwrap();
    if let Some(h) = wmo_group_header(bytes) {
        slot.nav.flags = h.flags;
        slot.nav.ref_start = h.portal_ref_start;
        slot.nav.ref_count = h.portal_ref_count;
        slot.nav.area_table_id = h.area_table_id;
        slot.nav.fog_indices = h.fog_indices;
        slot.nav.group_liquid = h.group_liquid;
    }
    let (mut positions, mut indices) = (Vec::new(), Vec::new());
    accumulate_wmo_group_collision(bytes, &mut positions, &mut indices);
    slot.walking_triangles = triangles(&positions, &indices);
    positions.clear();
    indices.clear();
    accumulate_wmo_group_camera_only_collision(bytes, &mut positions, &mut indices);
    slot.camera_only_triangles = triangles(&positions, &indices);
    slot.light_refs = wmo_group_light_refs(bytes);
    slot.doodad_refs = wmo_group_doodad_refs(bytes);
    slot.footprint = wmo_group_footprint_tris(bytes);
    slot.liquid = wmo_group_liquid_mesh(bytes);
}

fn triangles(positions: &[[f32; 3]], indices: &[u32]) -> Vec<Triangle> {
    let mut out = Vec::new();
    for t in indices.as_chunks::<3>().0 {
        if let (Some(&a), Some(&b), Some(&c)) = (
            positions.get(t[0] as usize),
            positions.get(t[1] as usize),
            positions.get(t[2] as usize),
        ) {
            out.push([a, b, c]);
        }
    }
    out
}

pub fn missing_group(output: &mut RegionEnvironment, source_path: String) {
    output.missing.push(MissingEnvironmentInput {
        source_path,
        reason: "source_group_unreadable".into(),
        required: false,
    });
}

pub fn finish_model(model: &mut WmoEnvironmentModel) {
    let refs: Vec<_> = model
        .groups
        .iter()
        .map(|g| g.as_ref().map_or_else(Vec::new, |g| g.doodad_refs.clone()))
        .collect();
    model.doodad_owner = modr_owners(model.doodads.len(), &refs);
    model.doodad_groups = modr_refs(model.doodads.len(), &refs);
    let mut liquids: Vec<_> = model
        .groups
        .iter_mut()
        .map(|g| g.as_mut().and_then(|g| g.liquid.take()))
        .collect();
    resolve_shared_liquid_cells(&mut liquids);
    for (slot, liquid) in model.groups.iter_mut().zip(liquids) {
        if let Some(group) = slot {
            group.liquid = liquid;
        }
    }
}

/// Verbatim source loader policy: shared MLIQ cells have one stable drawer (the
/// lowest group index). This is benilla's documented replacement for WoW's
/// per-frame portal-depth colouring; it is not a new Myth heuristic.
fn resolve_shared_liquid_cells(group_liquids: &mut [Option<LiquidMesh>]) {
    let key = |m: &LiquidMesh, c: usize| -> Option<(i32, i32)> {
        let (cols, rows) = (m.grid[0] as usize, m.grid[1] as usize);
        let (xt, yt) = (cols.checked_sub(1)?, rows.checked_sub(1)?);
        let (tx, ty) = (c % xt, c / xt);
        if ty >= yt {
            return None;
        }
        let a = m.positions.get(ty * cols + tx)?;
        let b = m.positions.get((ty + 1) * cols + tx + 1)?;
        Some((
            (0.5 * (a[0] + b[0]) * 100.).round() as i32,
            (0.5 * (a[1] + b[1]) * 100.).round() as i32,
        ))
    };
    let mut owner: HashMap<(i32, i32), usize> = HashMap::new();
    for (gi, slot) in group_liquids.iter().enumerate() {
        let Some(m) = slot else { continue };
        for c in 0..m.wet.len() {
            if !m.wet[c] || !m.shared[c] {
                continue;
            }
            if let Some(k) = key(m, c) {
                owner.entry(k).or_insert(gi);
            }
        }
    }
    if owner.is_empty() {
        return;
    }
    for (gi, slot) in group_liquids.iter_mut().enumerate() {
        let Some(m) = slot else { continue };
        let keys: Vec<_> = (0..m.wet.len()).map(|c| key(m, c)).collect();
        let shared = m.shared.clone();
        m.retain_cells(|c| !shared[c] || keys[c].is_none_or(|k| owner.get(&k) == Some(&gi)));
        if m.indices.is_empty() {
            *slot = None;
        }
    }
}

pub fn placement(
    id: PlacementId,
    model: u32,
    name_set: u16,
    position: [f32; 3],
    rotation: [f32; 3],
) -> WmoPlacement {
    WmoPlacement {
        id,
        model,
        name_set,
        transform: source_transform(position, rotation, 1.),
    }
}

/// Absolute source-render SRT for MDDF as well as MODF, before the visual
/// importer's region-origin subtraction and optional quaternion normalization.
pub fn source_transform(position: [f32; 3], rotation: [f32; 3], scale: f32) -> SourceTransform {
    SourceTransform {
        translation: [-position[1], position[2], -position[0]],
        rotation: placement_rotation(rotation).to_array(),
        scale: [scale; 3],
    }
}

/// Pinned coords::placement_rotation, without the older visual adapter's extra
/// normalization. Transform::transform_point then applies scale, quat, translate.
fn placement_rotation(r: [f32; 3]) -> Quat {
    use std::f32::consts::{FRAC_PI_2, PI};
    let q = Quat::from_rotation_x(FRAC_PI_2)
        * Quat::from_rotation_y(r[1].to_radians() - PI)
        * Quat::from_rotation_z(-r[0].to_radians())
        * Quat::from_rotation_x(r[2].to_radians() - FRAC_PI_2);
    let basis = Quat::from_mat3(&Mat3::from_cols(
        Vec3::new(0.0, 0.0, -1.0),
        Vec3::new(-1.0, 0.0, 0.0),
        Vec3::new(0.0, 1.0, 0.0),
    ));
    basis * q * basis.inverse()
}

// Source MODR identity.

/// Pinned `modr_owners`: the first referencing group owns the lighting list,
/// independently of the complete visibility referrer set returned below.
pub fn modr_owners(doodad_count: usize, group_doodad_refs: &[Vec<u16>]) -> Vec<Option<u16>> {
    let mut owner = vec![None; doodad_count];
    for (gi, refs) in group_doodad_refs.iter().enumerate() {
        for &di in refs {
            if let Some(slot) = owner.get_mut(di as usize) {
                slot.get_or_insert(gi as u16);
            }
        }
    }
    owner
}

/// `benilla-assets/src/wmo.rs::modr_refs`, preserving group slot order and
/// duplicate suppression. A doodad can belong to multiple visible rooms.
pub fn modr_refs(doodad_count: usize, group_doodad_refs: &[Vec<u16>]) -> Vec<Vec<u16>> {
    let mut refs: Vec<Vec<u16>> = vec![Vec::new(); doodad_count];
    for (gi, group) in group_doodad_refs.iter().enumerate() {
        for &di in group {
            if let Some(slot) = refs.get_mut(di as usize) {
                if slot.last() != Some(&(gi as u16)) {
                    slot.push(gi as u16);
                }
            }
        }
    }
    refs
}
