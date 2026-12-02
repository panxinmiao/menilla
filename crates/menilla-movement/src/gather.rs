//! World-space readiness for collision gathers (Benilla 0.3.1 terrain_stream/residency).
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use crate::TerrainResidency;

type Tile = (u32, u32);
type Chunk = (i32, i32);
type Bounds = [[f32; 3]; 2];

/// A newly admitted tile can reference a building across an already resident tile.
/// Keep that footprint until each consumer has switched to a hull snapshot containing it.
struct Admission {
    generation: u64,
    buildings: Vec<(u32, Bounds)>,
    doodads: Vec<(Chunk, Vec<u32>)>,
}

#[derive(Default)]
struct State {
    generation: u64,
    tiles: BTreeMap<Tile, Admission>,
    failed: BTreeSet<(i32, i32)>,
    transports: BTreeMap<u64, Chunk>,
}

#[derive(Clone, Default)]
pub struct GatherReadiness(Arc<RwLock<State>>);

impl GatherReadiness {
    pub fn generation(&self) -> u64 {
        self.0.read().unwrap().generation
    }

    pub fn admit_tile(
        &self,
        tile: Tile,
        buildings: Vec<(u32, Bounds)>,
        doodads: Vec<(Chunk, Vec<u32>)>,
    ) {
        let mut s = self.0.write().unwrap();
        s.failed.remove(&(tile.0 as i32, tile.1 as i32));
        s.generation += 1;
        let generation = s.generation;
        s.tiles.insert(
            tile,
            Admission {
                generation,
                buildings,
                doodads,
            },
        );
    }

    pub fn retire_tile(&self, tile: Tile) {
        self.0.write().unwrap().tiles.remove(&tile);
    }

    pub fn fail_tile(&self, tile: Tile) {
        self.0
            .write()
            .unwrap()
            .failed
            .insert((tile.0 as i32, tile.1 as i32));
    }

    /// A failed open completes that def with no hull, even for an older snapshot.
    pub fn fail_placement(&self, wmo: bool, id: u32) {
        for admission in self.0.write().unwrap().tiles.values_mut() {
            if wmo {
                admission.buildings.retain(|(uid, _)| *uid != id);
            } else {
                admission.doodads.retain_mut(|(_, ids)| {
                    ids.retain(|uid| *uid != id);
                    !ids.is_empty()
                });
            }
        }
    }

    /// M2 transport defs occupy their position's chunk until their model open completes.
    pub fn set_transport(&self, guid: u64, pending_at: Option<[f32; 3]>) {
        let mut s = self.0.write().unwrap();
        if let Some(p) = pending_at {
            s.transports.insert(guid, Self::chunk(p[0], p[1]));
        } else {
            s.transports.remove(&guid);
        }
    }

    /// Chunk columns run along WoW y, rows along x. Match the source float store and fistp.
    pub fn chunk(x: f32, y: f32) -> Chunk {
        let index =
            |v: f32| ((f64::from((17066.666_f32 - v) * 0.24) - 0.5).round_ties_even() as i32) >> 3;
        (index(y), index(x))
    }

    pub(crate) fn terrain_ready(
        &self,
        terrain: &TerrainResidency,
        min: [f32; 2],
        max: [f32; 2],
    ) -> bool {
        let s = self.0.read().unwrap();
        terrain.box_resident_or(min, max, |tile| s.failed.contains(&tile))
    }

    pub(crate) fn ready(
        &self,
        terrain: Option<&TerrainResidency>,
        generation: u64,
        min: [f32; 3],
        max: [f32; 3],
        mask: u32,
    ) -> bool {
        let s = self.0.read().unwrap();
        let first = Self::chunk(max[0], max[1]);
        let last = Self::chunk(min[0], min[1]);
        let touches =
            |&(x, y): &Chunk| (first.0..=last.0).contains(&x) && (first.1..=last.1).contains(&y);
        if generation < s.generation {
            for a in s.tiles.values().filter(|a| a.generation > generation) {
                if a.buildings
                    .iter()
                    .any(|(_, [lo, hi])| (0..3).all(|i| lo[i] <= max[i] && hi[i] >= min[i]))
                {
                    return false;
                }
                if terrain.is_some()
                    && mask & 0xf != 0
                    && a.doodads.iter().any(|(chunk, _)| touches(chunk))
                {
                    return false;
                }
            }
        }
        terrain.is_none_or(|r| {
            r.box_resident_or([min[0], min[1]], [max[0], max[1]], |t| {
                s.failed.contains(&t)
            }) && (mask & 0xf00000 == 0 || !s.transports.values().any(touches))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BodyGeometry, BodyWorld};

    fn body(shared: &GatherReadiness, tiles: Option<Vec<[i32; 2]>>) -> BodyWorld {
        BodyWorld::new(&BodyGeometry {
            terrain_tiles: tiles,
            resident: true,
            ..Default::default()
        })
        .unwrap()
        .with_gather_readiness(shared.clone(), shared.generation())
    }

    #[test]
    fn old_hulls_wait_at_an_overlapping_building_and_doodads_use_their_referenced_chunk() {
        let ready = GatherReadiness::default();
        let tiles = Some(vec![[32, 32]]);
        let old = body(&ready, tiles.clone());
        let point = [-10., -10., 7.];
        let doorway = [-10., -10., 30.];
        let global = body(&ready, None);
        let other = [-50., -50., 7.];
        ready.admit_tile(
            (33, 32),
            vec![(19, [doorway, [-9., -9., 35.]])],
            vec![(GatherReadiness::chunk(point[0], point[1]), vec![5, 6])],
        );
        assert!(!old.gather_ready(doorway, doorway, 0));
        assert!(!global.gather_ready(doorway, doorway, 0));
        assert!(global.gather_ready(point, point, 0xf));
        assert!(old.gather_ready(point, point, 0xf00000));
        assert!(!old.gather_ready(point, point, 0xf));
        assert!(old.gather_ready(other, other, 0xf));
        let new = body(&ready, tiles);
        assert!(new.gather_ready(doorway, doorway, 0xf));
        assert!(new.gather_ready(point, point, 0xf));
        assert!(!old.gather_ready(doorway, doorway, 0));
        ready.fail_placement(false, 5);
        assert!(!old.gather_ready(point, point, 0xf));
        ready.fail_placement(false, 6);
        assert!(old.gather_ready(point, point, 0xf));
        ready.retire_tile((33, 32));
        assert!(old.gather_ready(doorway, doorway, 0xf));
    }

    #[test]
    fn a_failed_authored_tile_releases_the_gather_without_admitting_neighbors() {
        let ready = GatherReadiness::default();
        let world = body(&ready, Some(vec![]));
        let at = [-1., -1., 5.];
        let beyond = [10., -1., 5.];
        assert!(!world.gather_ready(at, at, 0));
        ready.fail_tile((32, 32));
        assert!(world.gather_ready(at, at, 0));
        assert!(!world.gather_ready(at, beyond, 0));
        assert!(world.source_box_resident([-1., -1.], [-1., -1.]));
    }
}
