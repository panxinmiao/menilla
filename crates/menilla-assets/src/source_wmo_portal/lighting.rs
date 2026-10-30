//! Entity light-attachment and footprint rays from pinned benilla
//! 7a403d0506fc4958f9aedb1f358d8032e3720240 wmo_portal/interior.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! The raw environment owns footprints/MOLT/MOLR. Only face-derived indices
//! are prepared here; no new room authority or geometry parser is introduced.
pub use super::body::LightAttach;
use super::*;
use crate::environment_data::WmoEnvironmentModel;
use crate::source_prop_light::PropLobeLight;

/// Source light law; an exterior WMO face forces lit, independent of terrain.
pub enum IndoorVerdict {
    Outdoors,
    OutdoorsOnWmo,
    DayNight,
    Baked {
        mocv: [u8; 3],
        lobes: Vec<PropLobeLight>,
    },
}

/// Face-derived bounds and the source ColumnGrid. Raw face bytes stay in the
/// Arc<RegionEnvironment>, avoiding another full footprint copy per query model.
pub(super) struct FootprintIndex {
    bounds: Vec<Option<([f32; 3], [f32; 3])>>,
    grids: Vec<Option<ColumnGrid>>,
}
impl FootprintIndex {
    pub(super) fn new(model: &WmoEnvironmentModel) -> Self {
        // Exact assets/wmo.rs footprint_tri_bounds / footprint_tri_grids loops,
        // adapted only from separate model arrays to the wire's group records.
        let bounds = model
            .groups
            .iter()
            .map(|g| {
                let fp = g.as_ref()?.footprint.as_ref()?;
                let mut bounds: Option<([f32; 3], [f32; 3])> = None;
                for &i in &fp.indices {
                    let Some(v) = fp.positions.get(i as usize) else {
                        continue;
                    };
                    let (min, max) = bounds.get_or_insert((*v, *v));
                    for a in 0..3 {
                        min[a] = min[a].min(v[a]);
                        max[a] = max[a].max(v[a]);
                    }
                }
                bounds
            })
            .collect();
        let grids = model
            .groups
            .iter()
            .map(|g| {
                let fp = g.as_ref()?.footprint.as_ref()?;
                let tris: Vec<&[u16; 3]> = fp.indices.as_chunks::<3>().0.iter().collect();
                ColumnGrid::build(tris.len(), |i| {
                    let mut lo = [f32::MAX; 2];
                    let mut hi = [f32::MIN; 2];
                    for &vi in tris[i] {
                        if let Some(v) = fp.positions.get(vi as usize) {
                            for a in 0..2 {
                                lo[a] = lo[a].min(v[a]);
                                hi[a] = hi[a].max(v[a]);
                            }
                        }
                    }
                    (lo, hi)
                })
            })
            .collect();
        Self { bounds, grids }
    }
}

pub(super) fn indoor_verdict_at(
    models: &[WmoModel],
    raw: &[WmoEnvironmentModel],
    indices: &[FootprintIndex],
    instances: &[(PlacementId, WmoPortalInstance)],
    terrain_height: &dyn Fn(Vec3) -> Option<f32>,
    anchor_world: Vec3,
    attach: LightAttach,
) -> (IndoorVerdict, Option<WmoRoom>) {
    let probe_world = anchor_world + Vec3::Y * 0.1;
    let placements: Vec<_> = instances.iter().map(|(id, inst)| (*id, inst)).collect();
    let Some((claim, _, inst, probe_local, key)) = super::body::nearest_claim(
        models,
        &placements,
        terrain_height,
        probe_world,
        attach,
        EXTERIOR | EXTERIOR_LIT,
    ) else {
        return (IndoorVerdict::Outdoors, None);
    };
    if claim.outdoor {
        return (IndoorVerdict::OutdoorsOnWmo, None);
    }
    let room = Some(WmoRoom {
        instance: key,
        group: claim.group as u16,
    });
    // The room belongs to the attach ray, not to the footprint ray.
    let model = &raw[inst.model as usize];
    let index = &indices[inst.model as usize];
    let sample = footprint_scan(model, index, probe_local, false, None).or_else(|| {
        matches!(attach, LightAttach::Containment)
            .then(|| footprint_scan(model, index, probe_local, true, None))
            .flatten()
    });
    let Some((gi, mocv, mopy_daynight, _)) = sample else {
        return (IndoorVerdict::DayNight, room);
    };
    if mopy_daynight {
        return (IndoorVerdict::DayNight, room);
    }
    let lobes = model
        .groups
        .get(gi)
        .and_then(Option::as_ref)
        .into_iter()
        .flat_map(|g| &g.light_refs)
        .filter_map(|&li| model.lights.get(li as usize))
        .filter(|l| l.is_omni())
        .map(|l| PropLobeLight {
            pos: inst
                .world_from_local
                .transform_point3(wow_to_render(l.position)),
            color_i: l.color.map(|c| c * l.intensity.max(0.0)),
            atten_start: l.attenuation_start,
            atten_end: l.attenuation_end,
        })
        .collect();
    (IndoorVerdict::Baked { mocv, lobes }, room)
}

pub(super) fn footprint_scan(
    model: &WmoEnvironmentModel,
    index: &FootprintIndex,
    probe_local: [f32; 3],
    up: bool,
    only_group: Option<usize>,
) -> Option<(usize, [u8; 3], bool, u8)> {
    let (px, py, pz) = (probe_local[0], probe_local[1], probe_local[2]);
    let mut best: Option<(f32, usize, [f32; 3], bool, u8)> = None;
    for (gi, group) in model.groups.iter().enumerate() {
        let Some(fp) = group.as_ref().and_then(|g| g.footprint.as_ref()) else {
            continue;
        };
        if only_group.is_some_and(|g| g != gi) {
            continue;
        }
        // Broad phase on the face-derived bounds, never an authored box, so the cull is exact: skip
        // a group whose XY bounds exclude the column or whose faces all lie past the probe.
        if let Some(Some((min, max))) = index.bounds.get(gi) {
            let past_probe = if up { max[2] < pz } else { min[2] > pz };
            if px < min[0] || px > max[0] || py < min[1] || py > max[1] || past_probe {
                continue;
            }
        }
        // Narrow phase: the column index, else every face. The index yields faces in ascending
        // order, so the later-face-wins tie resolves as the linear scan does.
        let mut consider = |ti: usize| {
            let Some(tri) = fp.indices.get(ti * 3..ti * 3 + 3) else {
                return;
            };
            let (Some(&a), Some(&b), Some(&c)) = (
                fp.positions.get(tri[0] as usize),
                fp.positions.get(tri[1] as usize),
                fp.positions.get(tri[2] as usize),
            ) else {
                return;
            };
            // 2D barycentric in the down-ray's projection (x/y), inclusive edges.
            let det = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
            if det.abs() < 1e-9 {
                return;
            }
            let wb = ((px - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (py - a[1])) / det;
            let wc = ((b[0] - a[0]) * (py - a[1]) - (px - a[0]) * (b[1] - a[1])) / det;
            let wa = 1.0 - wb - wc;
            if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                return;
            }
            let z = wa * a[2] + wb * b[2] + wc * c[2];
            let (past_probe, farther) = match up {
                false => (z > pz, best.is_some_and(|(bz, ..)| z < bz)),
                true => (z < pz, best.is_some_and(|(bz, ..)| z > bz)),
            };
            if past_probe || farther {
                return;
            }
            let (Some(ca), Some(cb), Some(cc)) = (
                fp.mocv.get(tri[0] as usize),
                fp.mocv.get(tri[1] as usize),
                fp.mocv.get(tri[2] as usize),
            ) else {
                return;
            };
            let mocv = [
                wa * f32::from(ca[0]) + wb * f32::from(cb[0]) + wc * f32::from(cc[0]),
                wa * f32::from(ca[1]) + wb * f32::from(cb[1]) + wc * f32::from(cc[1]),
                wa * f32::from(ca[2]) + wb * f32::from(cb[2]) + wc * f32::from(cc[2]),
            ];
            let mopy = fp.mopy_flags.get(ti).is_some_and(|f| f & 0x1 != 0);
            let material = fp.mopy_material.get(ti).copied().unwrap_or(0xFF);
            best = Some((z, gi, mocv, mopy, material));
        };
        match index.grids.get(gi).and_then(Option::as_ref) {
            Some(grid) => grid.candidates(px, py).for_each(&mut consider),
            None => (0..fp.indices.len() / 3).for_each(&mut consider),
        }
    }
    best.map(|(_, gi, mocv, mopy, material)| {
        (
            gi,
            mocv.map(|v| v.round().clamp(0.0, 255.0) as u8),
            mopy,
            material,
        )
    })
}
