//! CPU preparation of authored scene data, before host residency and gameplay projection.
//! Geometry readers remain the pinned benilla-formats implementations.
use crate::{environment_data::RegionEnvironment, environment_extract};
use anyhow::{Context, Result};
use benilla_formats::{
    Chain, ChunkMesh, CollisionMesh, Doodad, WmoInstance, accumulate_wmo_group_camera_collision,
    accumulate_wmo_group_collision, adt_to_tile_mesh, parse_wmo_root,
};
use std::{collections::BTreeMap, ops::Range};

pub mod movement;
mod rooms;
mod wmo;
pub use rooms::RoomPlacement;
pub use wmo::{PreparedWmo, PreparedWmoGroup};

/// Whole source chunks and first-seen placement IDs, in the caller's tile order.
/// Host-selected render bounds and navigation projections do not alter this source data.
pub struct AdtSources {
    pub chunks: Vec<ChunkMesh>,
    pub tiles: Vec<(String, Range<usize>)>,
    pub doodads: BTreeMap<u32, Doodad>,
    pub wmos: BTreeMap<u32, WmoInstance>,
    pub environment: RegionEnvironment,
}

pub fn read_adts(
    chain: &mut Chain,
    paths: &[String],
    progress: &mut impl FnMut(usize, usize),
) -> Result<AdtSources> {
    let mut output = AdtSources {
        chunks: Vec::new(),
        tiles: Vec::new(),
        doodads: BTreeMap::new(),
        wmos: BTreeMap::new(),
        environment: RegionEnvironment::default(),
    };
    progress(0, paths.len());
    for (index, path) in paths.iter().enumerate() {
        let tile = adt_to_tile_mesh(&chain.read(path)?)?;
        environment_extract::append_terrain(&mut output.environment, path, &tile.chunks);
        let first = output.chunks.len();
        output.chunks.extend(tile.chunks);
        output
            .tiles
            .push((path.clone(), first..output.chunks.len()));
        for placement in tile.wmos {
            output.wmos.entry(placement.unique_id).or_insert(placement);
        }
        for placement in tile.doodads {
            output
                .doodads
                .entry(placement.unique_id)
                .or_insert(placement);
        }
        progress(index + 1, paths.len());
    }
    Ok(output)
}

#[derive(Clone, Copy)]
pub enum CollisionKind {
    Physical,
    Camera,
}

/// Pinned WMO walking/camera masks and group order; no orientation or gameplay filtering.
pub fn read_wmo_collision(
    chain: &mut Chain,
    source: &str,
    kind: CollisionKind,
) -> Result<CollisionMesh> {
    let path = source.to_ascii_lowercase();
    let root = parse_wmo_root(&chain.read(&path)?)?;
    let stem = path.strip_suffix(".wmo").context("WMO suffix missing")?;
    let (mut positions, mut indices) = (Vec::new(), Vec::new());
    for group in 0..root.group_count() {
        let bytes = chain.read(&format!("{stem}_{group:03}.wmo"))?;
        match kind {
            CollisionKind::Camera => {
                accumulate_wmo_group_camera_collision(&bytes, &mut positions, &mut indices)
            }
            CollisionKind::Physical => {
                accumulate_wmo_group_collision(&bytes, &mut positions, &mut indices)
            }
        }
    }
    Ok(CollisionMesh { positions, indices })
}

/// Read source groups in index order into the canonical query model and the
/// host's room metadata. Missing/corrupt reads remain errors at this boundary.
pub fn append_wmo_groups(
    chain: &mut Chain,
    source: &str,
    root: &benilla_formats::WmoRoot,
    mut environment: Option<&mut crate::environment_data::WmoEnvironmentModel>,
    placement: &RoomPlacement<'_>,
    rooms: &mut Vec<serde_json::Value>,
) -> Result<()> {
    let stem = source.trim_end_matches(".wmo").trim_end_matches(".WMO");
    for group in 0..root.group_count() {
        let bytes = chain.read(&format!("{stem}_{group:03}.wmo"))?;
        if let Some(model) = environment.as_deref_mut() {
            environment_extract::group(model, group, &bytes);
        }
        if let Some(room) = placement.group(group, &bytes, root) {
            rooms.push(room);
        }
    }
    Ok(())
}
