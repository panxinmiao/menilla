//! Source footfall surface/catalog joins; animation crossings remain actor-owned.
//! Pinned benilla sound/footsteps.rs and world/surface.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::rooms::{AudioLocation, Rooms};
use crate::runtime::source_footfall::{self, Display, FootfallFrame};
use anyhow::Result;
use benilla_formats::{self as bf, Chain, ChunkMesh, FootstepCatalog, MaterialCatalog};
use menilla_assets::source_wmo_portal::{AudioEnvironmentFrame, UnitSurface};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Copy)]
pub struct Cue {
    pub kit: u32,
    pub position: [f32; 3],
    pub footstep_lane: bool,
}

/// Read-only query data prepared by the loading Worker, not another render mesh.
#[derive(Serialize, Deserialize)]
pub struct FootstepData {
    chunks: Vec<ChunkMesh>,
    rooms: Rooms,
    catalog: FootstepCatalog,
    materials: MaterialCatalog,
    missing_tiles: Vec<String>,
}
fn surface_chunk(mut chunk: ChunkMesh) -> ChunkMesh {
    chunk.normals.clear();
    chunk.uvs.clear();
    chunk.indices.clear();
    chunk.alpha_map = None;
    chunk.shadow = None;
    chunk.base_texture = None;
    chunk.layer_textures.clear();
    chunk
}
impl FootstepData {
    /// A resident region already decoded these ADTs. Retain only the same
    /// source surface fields as read(), without parsing the tiles again.
    pub fn from_chunks<'a>(
        chain: &mut Chain,
        chunks: impl IntoIterator<Item = &'a ChunkMesh>,
    ) -> Result<Self> {
        let catalog = bf::load_footstep_catalog(chain)?;
        let materials = bf::load_material_catalog(chain)?;
        let rooms = Rooms::new(&Value::Null, bf::load_wmo_area_catalog(chain)?)?;
        Ok(Self {
            catalog,
            materials,
            rooms,
            missing_tiles: Vec::new(),
            chunks: chunks.into_iter().cloned().map(surface_chunk).collect(),
        })
    }
    /// The same unit-surface join as FSD, shared by the independent visual foot lane.
    /// A claimed WMO floor never retries on outdoor terrain.
    pub fn leaves_footprints(&self, environment: AudioEnvironmentFrame) -> bool {
        let terrain = match environment.unit_surface {
            UnitSurface::Unknown => None,
            UnitSurface::Wmo(terrain) => terrain,
            UnitSurface::Outdoors => {
                let wow = menilla_assets::myth_to_wow(environment.feet_absolute_render.into());
                bf::ground_effect_at(&self.chunks, wow)
                    .and_then(|effect| self.catalog.terrain_of(effect))
            }
        };
        terrain.is_some_and(|terrain| self.catalog.terrain_leaves_footprints(terrain))
    }
    pub fn read(chain: &mut Chain, adts: &[String]) -> Result<Self> {
        let catalog = bf::load_footstep_catalog(chain)?;
        let materials = bf::load_material_catalog(chain)?;
        let rooms = Rooms::new(&Value::Null, bf::load_wmo_area_catalog(chain)?)?;
        let mut chunks = Vec::new();
        let mut missing_tiles = Vec::new();
        for path in adts {
            match chain
                .read(path)
                .and_then(|bytes| bf::adt_to_tile_mesh(&bytes))
            {
                Ok(tile) => {
                    chunks.extend(tile.chunks.into_iter().map(surface_chunk));
                }
                Err(error) => missing_tiles.push(format!("{path}: {error:#}")),
            }
        }
        Ok(Self {
            chunks,
            rooms,
            catalog,
            materials,
            missing_tiles,
        })
    }

    pub fn kit_ids(&self, classes: impl IntoIterator<Item = u32>) -> Vec<u32> {
        let mut ids: Vec<_> = classes
            .into_iter()
            .flat_map(|class| self.catalog.kits_for_class(class))
            .flat_map(|(dry, splash)| [dry, splash])
            .filter(|id| *id != 0)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    pub fn kit_ids_for_displays(&self, displays: impl IntoIterator<Item = Display>) -> Vec<u32> {
        kits_for_displays(&self.catalog, &self.materials, displays)
    }

    pub fn audio_location(&self, environment: Option<AudioEnvironmentFrame>) -> AudioLocation {
        let Some(environment) = environment else {
            return AudioLocation::default();
        };
        let wow = menilla_assets::myth_to_wow(environment.feet_absolute_render.into());
        let area_room = self.rooms.row(environment.area_interior);
        let listener_room = self.rooms.row(environment.listener_interior);
        AudioLocation {
            area: area_room
                .as_ref()
                .map(|row| row.area_table_id)
                .filter(|id| *id != 0)
                .or_else(|| bf::area_id_at(&self.chunks, wow)),
            interior: listener_room.as_ref().map(Into::into),
        }
    }

    pub fn sample(&self, frame: FootfallFrame, display: Display, native: Display) -> Vec<Cue> {
        if frame.gated() {
            return Vec::new();
        }
        let mut cues = Vec::with_capacity(2);
        // Source foley precedes the class and swim gates. A Player material is
        // an explicit worn-item fact; unknown chest data never uses creature art.
        let material = frame.foley_material.or_else(|| {
            (frame.kind == source_footfall::FootfallKind::Creature)
                .then_some(display.foley_material)
                .flatten()
        });
        if let Some(kit) = material.and_then(|material| self.materials.foley_kit(material)) {
            let mut position = frame.origin;
            position[1] += 2.;
            cues.push(Cue {
                kit,
                position,
                footstep_lane: false,
            });
        }
        let terrain = match frame.environment.unit_surface {
            UnitSurface::Unknown => None,
            UnitSurface::Wmo(terrain) => terrain,
            UnitSurface::Outdoors => {
                let wow =
                    menilla_assets::myth_to_wow(frame.environment.feet_absolute_render.into());
                bf::ground_effect_at(&self.chunks, wow)
                    .and_then(|effect| self.catalog.terrain_of(effect))
            }
        };
        let row = terrain.and_then(|terrain| self.catalog.resolve_terrain(display.class, terrain));
        if let Some(kit) = source_footfall::step_kit(
            display.class,
            frame.environment.unit_water_depth,
            native.collision_height(frame.scale),
            row,
        ) {
            cues.push(Cue {
                kit,
                position: frame.point,
                footstep_lane: true,
            });
        }
        cues
    }

    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }
    pub fn evidence(&self) -> Value {
        json!({"chunks":self.chunks.len(),"missing_tiles":self.missing_tiles,
            "rooms":self.rooms.evidence(),"surface":"source UnitSurface; WMO material without ADT retry, otherwise source ground-effect layer",
            "water":"same-unit water depth, splash while wading, silent deeper than native collision height * 0.75",
            "foley":"Player uses explicit worn chest; Creature uses its own model material; unknown material is silent"})
    }
}

/// The exact runtime footfall dependency closure, reusable by cold bundle tools.
/// Includes dry/splash rows and model foley even for a class-zero creature.
pub fn kits_for_displays(
    catalog: &FootstepCatalog,
    materials: &MaterialCatalog,
    displays: impl IntoIterator<Item = Display>,
) -> Vec<u32> {
    let displays = displays.into_iter().collect::<Vec<_>>();
    let mut ids = displays
        .iter()
        .flat_map(|d| catalog.kits_for_class(d.class))
        .flat_map(|(dry, splash)| [dry, splash])
        .filter(|id| *id != 0)
        .collect::<Vec<_>>();
    ids.extend(
        displays
            .iter()
            .filter_map(|d| d.foley_material)
            .filter_map(|m| materials.foley_kit(m)),
    );
    ids.sort_unstable();
    ids.dedup();
    ids
}
