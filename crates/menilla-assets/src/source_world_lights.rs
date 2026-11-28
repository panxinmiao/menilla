//! Source-authored WMO/M2 placed-light recipes and MODD probe inputs.
//! Pinned benilla 7a403d0506fc4958f9aedb1f358d8032e3720240:
//! assets/wmo.rs, assets/coords.rs, world/terrain_stream/spawn/{mod,fx}.rs,
//! and world/lighting/global_light.rs. Copyright (c) 2026 Sam.
//! Source SRT arithmetic also follows bevy_transform 0.18.1 Transform methods.
//! Copyright Bevy contributors. SPDX-License-Identifier: MIT OR Apache-2.0.
//!
//! Pure data only. No GPU allocation, scene writes, room election, shadow
//! authority or lifetime registry is created here. Callers pass actual source
//! placements, actually published MODD indices, and the sole camera PVS verdict.
use crate::environment_data::{
    RegionEnvironment, SourceTransform, WmoEnvironmentModel, WmoPlacement,
};
use crate::model_lighting::{Probe, WorldPointLight};
use crate::source_prop_light::{fold_interior_probe, PropLight, PropLobeLight};
use crate::source_wmo_portal::{visibility::VisibilityFrame, CameraVerdict, PlacementId, WmoGroupVis};
use anyhow::{ensure, Context, Result};
use benilla_formats::{M2Bounds, WmoDoodad, WmoGroupInfo};
use glam::{Mat3, Quat, Vec3};

use std::sync::Arc;
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct DecodedModelLight {
    pub def: benilla_formats::M2Light,
    pub bone_pivot: [f32; 3],
}

/// One MODD doodad's lighting base. The reference fills an interior doodad's words at create from
/// the MODD colour: `0x694e90` calls `0x6a77e0`, diffuse floor `0x70`, ambient cap `0x60`.
#[derive(Clone, PartialEq, Debug)]
pub enum DoodadBase {
    /// The sky-lit lane of an exterior-group doodad.
    Exterior,
    /// An interior-group doodad: the MODD-colour base and the owning group's light refs.
    Interior(InteriorPropBase),
}

/// An interior MODD doodad's base light, independent of the time of day.
#[derive(Clone, PartialEq, Debug)]
pub struct InteriorPropBase {
    /// The ambient word, [`cap96`] of the MODD colour, RGB 0..1.
    pub ambient: [f32; 3],
    /// The diffuse word, [`floor112`] of the MODD colour, lit along the fixed axis
    /// (−0.30822, −0.30822, −0.9), never the sun.
    pub diffuse: [f32; 3],
    /// The owning group's MOLR refs into `WmoEnvironmentModel::lights`, the only point lights it folds
    /// (range-gated by attenStart and attenEnd); empty means none, its own flame included.
    pub light_refs: Vec<u16>,
}

pub fn cap96(c: [u8; 3]) -> [f32; 3] {
    let max = c[0].max(c[1]).max(c[2]);
    if max <= 96 {
        return c.map(|v| f32::from(v) / 255.0);
    }
    let scale = ((96.0 * 255.0 / f32::from(max)) - 0.5).round_ties_even() as u32;
    c.map(|v| ((u32::from(v) * scale + 255) >> 8) as f32 / 255.0)
}

fn floor_raise(c: [u8; 3], thresh: u8) -> [f32; 3] {
    let max = c[0].max(c[1]).max(c[2]);
    if max >= thresh || max == 0 {
        return c.map(|v| f32::from(v) / 255.0);
    }
    // Integer math: a float `v · (thresh/max)` can land under `thresh`, truncating to `thresh − 1`.
    c.map(|v| ((u32::from(v) * u32::from(thresh)) / u32::from(max)) as f32 / 255.0)
}

pub fn floor112(c: [u8; 3]) -> [f32; 3] {
    floor_raise(c, 112)
}

pub fn modr_owners(doodad_count: usize, group_doodad_refs: &[Vec<u16>]) -> Vec<Option<u16>> {
    let mut owner: Vec<Option<u16>> = vec![None; doodad_count];
    for (gi, refs) in group_doodad_refs.iter().enumerate() {
        for &di in refs {
            if let Some(slot) = owner.get_mut(di as usize) {
                slot.get_or_insert(gi as u16);
            }
        }
    }
    owner
}

pub fn modr_refs(doodad_count: usize, group_doodad_refs: &[Vec<u16>]) -> Vec<Arc<[u16]>> {
    let mut refs: Vec<Vec<u16>> = vec![Vec::new(); doodad_count];
    for (gi, group) in group_doodad_refs.iter().enumerate() {
        for &di in group {
            if let Some(slot) = refs.get_mut(di as usize) {
                // MODR may name the same doodad twice in one group; the cull only needs the set.
                if slot.last() != Some(&(gi as u16)) {
                    slot.push(gi as u16);
                }
            }
        }
    }
    refs.into_iter().map(Arc::from).collect()
}

pub fn resolve_doodad_bases(
    doodads: &[WmoDoodad],
    groups: &[Option<WmoGroupInfo>],
    owner: &[Option<u16>],
    refs: &[Arc<[u16]>],
    group_light_refs: &[Vec<u16>],
) -> Vec<DoodadBase> {
    let interior_group = |gi: &u16| -> bool {
        groups
            .get(*gi as usize)
            .and_then(Option::as_ref)
            .is_some_and(|g: &WmoGroupInfo| g.interior)
    };
    doodads
        .iter()
        .enumerate()
        .map(|(di, d)| {
            let Some(gi) = owner.get(di).copied().flatten() else {
                return DoodadBase::Exterior;
            };
            // Exterior is absorbing across the whole referrer set.
            let all_interior = refs
                .get(di)
                .is_some_and(|gs| !gs.is_empty() && gs.iter().all(interior_group));
            if !all_interior {
                return DoodadBase::Exterior;
            }
            let rgb = [d.color[0], d.color[1], d.color[2]];
            DoodadBase::Interior(InteriorPropBase {
                ambient: cap96(rgb),
                diffuse: floor112(rgb),
                light_refs: group_light_refs
                    .get(gi as usize)
                    .cloned()
                    .unwrap_or_default(),
            })
        })
        .collect()
}

/// Source first-referrer/all-referrers resolution over original fixed slots.
/// Missing MOGI entries preserve the source get(...).is_some_and(false) result;
/// they are not removed from this vector or inferred from MOGP/bounds.
pub struct PreparedWmoLighting<'a> {
    model: &'a WmoEnvironmentModel,
    bases: Vec<DoodadBase>,
}
impl<'a> PreparedWmoLighting<'a> {
    pub fn new(model: &'a WmoEnvironmentModel) -> Result<Self> {
        ensure!(
            model.doodad_owner.len() == model.doodads.len()
                && model.doodad_groups.len() == model.doodads.len(),
            "MODD ownership transport is not index-parallel"
        );
        let groups: Vec<_> = model
            .groups
            .iter()
            .map(|g| g.as_ref().and_then(|g| g.bounds))
            .collect();
        let refs: Vec<Arc<[u16]>> = model.doodad_groups.iter().cloned().map(Arc::from).collect();
        let molr: Vec<_> = model
            .groups
            .iter()
            .map(|g| g.as_ref().map_or_else(Vec::new, |g| g.light_refs.clone()))
            .collect();
        let bases =
            resolve_doodad_bases(&model.doodads, &groups, &model.doodad_owner, &refs, &molr);
        Ok(Self { model, bases })
    }
    pub fn base(&self, doodad_index: usize) -> Option<&DoodadBase> {
        self.bases.get(doodad_index)
    }

    /// Resolve one actually published MODD index. This deliberately does not
    /// choose a MODS set: MODF.doodad_set is distinct from name_set and is not
    /// currently stored on the environment placement.
    pub fn doodad(&self, placement: &WmoPlacement, doodad_index: usize) -> Option<StaticPropLight> {
        let d = self.model.doodads.get(doodad_index)?;
        if d.model.is_empty() {
            return None;
        }
        let local = wmo_doodad_local(d.position, d.orientation, d.scale);
        let light = match self.bases.get(doodad_index) {
            Some(DoodadBase::Interior(b)) => PropLight::Interior {
                ambient: b.ambient,
                diffuse: b.diffuse,
                lights: b
                    .light_refs
                    .iter()
                    .filter_map(|&li| self.model.lights.get(li as usize))
                    .filter(|l| l.is_omni())
                    .map(|l| PropLobeLight {
                        pos: transform_point(&placement.transform, wow_to_render(l.position)),
                        color_i: l.color.map(|c| c * l.intensity.max(0.0)),
                        atten_start: l.attenuation_start,
                        atten_end: l.attenuation_end,
                    })
                    .collect(),
            },
            _ => PropLight::Exterior,
        };
        let groups: Arc<[u16]> = self
            .model
            .doodad_groups
            .get(doodad_index)
            .cloned()
            .unwrap_or_default()
            .into();
        let room = portal_instance(self.model, placement.id)
            .filter(|_| !groups.is_empty())
            .map(|instance| WmoGroupVis {
                instance,
                groups: Arc::clone(&groups),
            });
        Some(StaticPropLight {
            placement: placement.id,
            doodad_index,
            model_path: d.model.clone(),
            world: mul_transform(&placement.transform, &local),
            groups,
            room,
            light,
        })
    }
}

/// Static MODD lighting input. Authored header-box centre is resolved only once
/// its own M2 payload is available; the current posed/election bounds are not used.
pub struct StaticPropLight {
    pub placement: PlacementId,
    pub doodad_index: usize,
    pub model_path: String,
    pub world: SourceTransform,
    pub groups: Arc<[u16]>,
    pub room: Option<WmoGroupVis>,
    pub light: PropLight,
}
impl StaticPropLight {
    /// Immutable placed header-box anchor, with the source SRT operation order.
    /// Scene global matrices may still be dirty when an async MODD first lands.
    pub fn reference_point(&self, bounds: &Option<M2Bounds>) -> Vec3 {
        let (_, center) = m2_fade(bounds, self.world.scale[0]);
        transform_point(&self.world, center)
    }
    pub fn probe(&self, model: &StaticM2LightInput) -> Option<Probe> {
        match &self.light {
            PropLight::Exterior => None,
            PropLight::Interior {
                ambient,
                diffuse,
                lights,
            } => {
                let ref_point = self.reference_point(&model.bounds);
                Some(fold_interior_probe(*ambient, *diffuse, ref_point, lights))
            }
        }
    }
    pub fn point_lights(&self, model: &StaticM2LightInput) -> Vec<PlacedPointLight> {
        let mut lights = placed_m2_lights(&model.lights, &self.world, self.room.as_ref());
        for light in &mut lights {
            light.owner_placement = Some(self.placement);
        }
        lights
    }
}

/// A positively decoded raw M2 lighting payload; empty lights is a valid source
/// result, while absent/versionless/unavailable data is not silently empty.
pub struct StaticM2LightInput {
    pub lights: Vec<DecodedModelLight>,
    pub bounds: Option<M2Bounds>,
}
impl StaticM2LightInput {
    pub fn from_m2(bytes: &[u8]) -> Result<Self> {
        let skeleton = benilla_formats::parse_m2_skeleton(bytes)?;
        let lights = benilla_formats::parse_m2_lights(bytes)
            .into_iter()
            .map(|def| DecodedModelLight {
                bone_pivot: usize::try_from(def.bone)
                    .ok()
                    .and_then(|i| skeleton.bones.get(i))
                    .map_or([0.; 3], |b| b.pivot),
                def,
            })
            .collect();
        Ok(Self {
            lights,
            bounds: Some(benilla_formats::parse_m2_bounds(bytes)?),
        })
    }
}

/// Source point_light recipe plus its source Transform/LightRooms components.
/// The slot/index remains an authored list index, not a renderer handle.
pub struct PlacedPointLight {
    /// Lifetime identity even for an ungated WMO fixture; separate from rooms.
    /// ADT M2 callers bind their own placement/node identity externally.
    pub owner_placement: Option<PlacementId>,
    pub authored_index: usize,
    pub position: Vec3,
    pub color: [f32; 3],
    pub intensity: f32,
    pub range: f32,
    pub room: Option<WmoGroupVis>,
}
const POINT_LIGHT_INTENSITY: f32 = 4.0 * std::f32::consts::PI;
const POINT_LIGHT_RANGE: f32 = 48.0;

fn point_light(
    authored_index: usize,
    position: Vec3,
    color: [f32; 3],
    intensity_scale: f32,
    room: Option<WmoGroupVis>,
) -> PlacedPointLight {
    PlacedPointLight {
        owner_placement: room.as_ref().map(|r| r.instance),
        authored_index,
        position,
        color,
        intensity: POINT_LIGHT_INTENSITY * intensity_scale.max(0.0),
        range: POINT_LIGHT_RANGE,
        room,
    }
}

/// Static placed M2 recipe. The original source uses def.position in the rest
/// placement; it does not add bone_pivot or sample a live bone in this lane.
pub fn placed_m2_lights(
    lights: &[DecodedModelLight],
    transform: &SourceTransform,
    room: Option<&WmoGroupVis>,
) -> Vec<PlacedPointLight> {
    lights
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            let l = &l.def;
            if !l.casts() {
                return None;
            }
            Some(point_light(
                i,
                transform_point(transform, wow_to_render(l.position)),
                l.diffuse_color,
                l.diffuse_intensity,
                room.cloned(),
            ))
        })
        .collect()
}

fn portal_instance(model: &WmoEnvironmentModel, id: PlacementId) -> Option<PlacementId> {
    let has_portals = !model.portal_refs.is_empty() && !model.portal_infos.is_empty();
    (has_portals || model.wmo_id != 0).then_some(id)
}

/// MOLT omni fixtures. The point-source recipe does not use attenuation_start /
/// attenuation_end; those fields remain load-bearing in the MODD SH fold above.
pub fn wmo_placement_lights(
    model: &WmoEnvironmentModel,
    placement: &WmoPlacement,
) -> Vec<PlacedPointLight> {
    let instance = portal_instance(model, placement.id);
    model
        .lights
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            if !l.is_omni() {
                return None;
            }
            let li = i as u16;
            let groups: Arc<[u16]> = model
                .groups
                .iter()
                .enumerate()
                .filter(|(_, group)| group.as_ref().is_some_and(|g| g.light_refs.contains(&li)))
                .map(|(gi, _)| gi as u16)
                .collect();
            let room = instance
                .filter(|_| !groups.is_empty())
                .map(|instance| WmoGroupVis { instance, groups });
            let mut light = point_light(
                i,
                transform_point(&placement.transform, wow_to_render(l.position)),
                l.color,
                l.intensity,
                room,
            );
            light.owner_placement = Some(placement.id);
            Some(light)
        })
        .collect()
}

/// All resident WMO fixtures, with the host's stable placement order retained.
/// Required omissions are not interpreted as a region with no lights.
pub fn region_wmo_lights(environment: &RegionEnvironment) -> Result<Vec<PlacedPointLight>> {
    ensure!(
        !environment.missing.iter().any(|m| m.required),
        "required source environment inputs are missing"
    );
    let mut out = Vec::new();
    for placement in &environment.wmo_placements {
        let model = environment
            .wmo_models
            .get(placement.model as usize)
            .context("WMO lighting placement model missing")?;
        out.extend(wmo_placement_lights(model, placement));
    }
    Ok(out)
}

/// Borrow the already computed camera PVS. This does not create a second room
/// classifier or a per-light camera. Unlike geometry, a missing named placement
/// refuses a light, retaining source room_admits' rider/despawn-skew behavior.
pub struct WorldLightFrame<'a>(VisibilityFrame<'a>);
impl<'a> WorldLightFrame<'a> {
    pub fn new(camera: &'a CameraVerdict) -> Self {
        Self(VisibilityFrame::with_projection(camera, None))
    }
    pub fn resolve(&self, light: &PlacedPointLight) -> WorldPointLight {
        light.resolve(&self.0)
    }
}

impl PlacedPointLight {
    pub fn resolve(&self, visibility: &VisibilityFrame<'_>) -> WorldPointLight {
        let room_admitted = match self.room.as_ref() {
            None => true,
            Some(room) => visibility.placement(room.instance).is_some_and(|pvs| {
                room.groups
                    .iter()
                    .any(|&gi| pvs.visible.get(gi as usize).copied().unwrap_or(true))
            }),
        };
        WorldPointLight {
            position: self.position,
            color: self.color,
            intensity: self.intensity,
            range: self.range,
            room_admitted,
        }
    }
}

fn wow_to_render(p: [f32; 3]) -> Vec3 {
    Vec3::new(-p[1], p[2], -p[0])
}
fn wow_to_render_quat() -> Quat {
    Quat::from_mat3(&Mat3::from_cols(
        Vec3::new(0., 0., -1.),
        Vec3::new(-1., 0., 0.),
        Vec3::new(0., 1., 0.),
    ))
}
fn wmo_doodad_local(position: [f32; 3], orientation: [f32; 4], scale: f32) -> SourceTransform {
    let to_render = wow_to_render_quat();
    let q = (to_render * Quat::from_array(orientation) * to_render.inverse()).normalize();
    SourceTransform {
        translation: wow_to_render(position).to_array(),
        rotation: q.to_array(),
        scale: [scale; 3],
    }
}
/// Original Bevy Transform::transform_point operation order, without Transform.
fn transform_point(t: &SourceTransform, mut point: Vec3) -> Vec3 {
    point = Vec3::from_array(t.scale) * point;
    point = Quat::from_array(t.rotation) * point;
    point += Vec3::from_array(t.translation);
    point
}
/// Source mul_transform's SRT composition, not affine decomposition. No second
/// application to baked render geometry is made; these are absolute light inputs.
fn mul_transform(a: &SourceTransform, b: &SourceTransform) -> SourceTransform {
    SourceTransform {
        translation: transform_point(a, Vec3::from_array(b.translation)).to_array(),
        rotation: (Quat::from_array(a.rotation) * Quat::from_array(b.rotation)).to_array(),
        scale: (Vec3::from_array(a.scale) * Vec3::from_array(b.scale)).to_array(),
    }
}

/// Source m2_fade: header-box centre, never idle/picked/posed geometry bounds.
/// A parsed missing header retains source origin/infinite-radius fallback.
pub fn m2_fade(bounds: &Option<M2Bounds>, scale: f32) -> (f32, Vec3) {
    match bounds {
        Some(b) => {
            let c = [
                (b.bbox_min[0] + b.bbox_max[0]) * 0.5,
                (b.bbox_min[1] + b.bbox_max[1]) * 0.5,
                (b.bbox_min[2] + b.bbox_max[2]) * 0.5,
            ];
            (b.sphere_radius * scale, wow_to_render(c))
        }
        None => (f32::INFINITY, Vec3::ZERO),
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;
    fn grp(interior: bool) -> Option<WmoGroupInfo> {
        Some(WmoGroupInfo {
            interior,
            show_skybox: false,
            bbox_min: [-1.0; 3],
            bbox_max: [1.0; 3],
        })
    }
    fn prop(color: [u8; 4]) -> WmoDoodad {
        WmoDoodad {
            model: "candle.m2".into(),
            position: [0.0; 3],
            orientation: [0.0, 0.0, 0.0, 1.0],
            scale: 1.0,
            color,
        }
    }

    #[test]
    fn cap96_matches_the_decoded_abbey_stands_bit_exact() {
        let as_bytes = |c: [f32; 3]| c.map(|v| (v * 255.0).round() as u8);
        assert_eq!(as_bytes(cap96([78, 76, 134])), [56, 55, 96]);
        assert_eq!(as_bytes(cap96([90, 86, 141])), [61, 59, 96]);
        assert_eq!(as_bytes(cap96([96, 40, 20])), [96, 40, 20]);
        assert_eq!(as_bytes(floor112([78, 76, 134])), [78, 76, 134]);
        assert_eq!(as_bytes(floor112([90, 86, 141])), [90, 86, 141]);
        let raised = as_bytes(floor112([56, 28, 14]));
        assert_eq!(raised[0], 112);
        assert_eq!(raised, [112, 56, 28]);
        // Black stays black in the reference too: it scales the HSV value by `thresh/max`
        // (`0x6a78a5`) and forces max to 1 only to keep that divide finite (`0x6a780e`).
        assert_eq!(as_bytes(floor112([0, 0, 0])), [0, 0, 0]);
    }

    #[test]
    fn modr_ownership_picks_the_lane_and_the_light_refs() {
        let doodads = vec![
            prop([90, 86, 141, 255]), // owned by interior group 0
            prop([90, 86, 141, 255]), // owned by exterior group 1
            prop([90, 86, 141, 255]), // referenced by no group
        ];
        let groups = [grp(true), grp(false)];
        let modr = vec![vec![0u16], vec![1u16]];
        let molr = vec![vec![7u16, 9u16], vec![3u16]];
        let owner = modr_owners(doodads.len(), &modr);
        let refs = modr_refs(doodads.len(), &modr);
        assert_eq!(owner, vec![Some(0), Some(1), None]);
        let bases = resolve_doodad_bases(&doodads, &groups, &owner, &refs, &molr);
        match &bases[0] {
            DoodadBase::Interior(b) => {
                assert_eq!(b.light_refs, vec![7, 9]);
                assert_eq!(b.diffuse.map(|v| (v * 255.0).round() as u8), [90, 86, 141]);
                assert_eq!(b.ambient.map(|v| (v * 255.0).round() as u8), [61, 59, 96]);
            }
            other => panic!("interior-group doodad must take the MODD-colour base, got {other:?}"),
        }
        assert_eq!(bases[1], DoodadBase::Exterior);
        assert_eq!(bases[2], DoodadBase::Exterior);
    }

    #[test]
    fn one_exterior_referrer_makes_the_whole_prop_exterior() {
        let doodads = vec![
            prop([0, 0, 0, 255]), // g0 (interior) names it first, g1 (exterior) also names it
            prop([0, 0, 0, 255]), // interior groups only
        ];
        let groups = [grp(true), grp(false), grp(true)];
        // g0 names both props, g1 (exterior) names only prop 0, g2 (interior) names only prop 1.
        let modr = vec![vec![0u16, 1u16], vec![0u16], vec![1u16]];
        let molr = vec![vec![7u16], Vec::new(), vec![4u16]];
        let owner = modr_owners(doodads.len(), &modr);
        let refs = modr_refs(doodads.len(), &modr);
        assert_eq!(
            owner,
            vec![Some(0), Some(0)],
            "g0 is the first referrer of both"
        );
        let bases = resolve_doodad_bases(&doodads, &groups, &owner, &refs, &molr);
        assert_eq!(
            bases[0],
            DoodadBase::Exterior,
            "the exterior referrer wins even though an interior group names it first"
        );
        match &bases[1] {
            DoodadBase::Interior(b) => {
                assert_eq!(b.ambient, [0.0; 3]);
                assert_eq!(b.diffuse, [0.0; 3]);
                assert_eq!(b.light_refs, vec![7]);
            }
            other => panic!("interior-only prop must keep the MODD-colour lane, got {other:?}"),
        }
    }

    #[test]
    fn no_molr_means_no_point_lights_at_all() {
        let bases = resolve_doodad_bases(
            &[prop([120, 110, 150, 255])],
            &[grp(true)],
            &[Some(0)],
            &[Arc::from(vec![0u16])],
            &[Vec::new()],
        );
        match &bases[0] {
            DoodadBase::Interior(b) => assert!(b.light_refs.is_empty()),
            other => panic!("expected interior base, got {other:?}"),
        }
    }

    #[test]
    fn a_shared_modd_takes_its_first_referencing_groups_molr() {
        // g0 names doodad 2; g1 names 0 and 2; g2 names 1, plus a ref past the end of the list.
        let modr = vec![vec![2u16], vec![0u16, 2u16], vec![1u16, 99u16]];
        assert_eq!(
            modr_owners(3, &modr),
            vec![Some(1), Some(2), Some(0)],
            "doodad 2 is named by g0 and g1 — g0 wins"
        );
        assert_eq!(modr_owners(2, &[]), vec![None, None]);
    }

    #[test]
    fn the_cull_key_is_every_referencing_group() {
        // The fixture above: g0 names 2; g1 names 0 and 2; g2 names 1 and an out-of-range ref.
        let modr = vec![vec![2u16], vec![0u16, 2u16], vec![1u16, 99u16]];
        let refs = modr_refs(3, &modr);
        assert_eq!(&*refs[0], &[1], "doodad 0 is named by g1 alone");
        assert_eq!(&*refs[1], &[2]);
        assert_eq!(
            &*refs[2],
            &[0, 1],
            "doodad 2 hangs in two rooms — either one draws it"
        );
        // A doodad named twice by one group counts once.
        assert_eq!(&*modr_refs(1, &[vec![0u16, 0u16]])[0], &[0]);
        assert!(modr_refs(2, &[])[0].is_empty());
    }
}

#[cfg(test)]
mod adapter_tests {
    use super::*;
    use crate::environment_data::{WmoEnvironmentGroup, WmoGroupNav};
    use crate::source_liquid::EyeLiquid;
    use crate::source_wmo_portal::{ExteriorWindows, PlacementPvs};
    use benilla_formats::{M2Light, WmoLight};

    fn transform() -> SourceTransform {
        SourceTransform {
            translation: [10., 20., 30.],
            rotation: [0., 0., 0., 1.],
            scale: [2.; 3],
        }
    }
    fn lamp(kind: u8, position: [f32; 3], intensity: f32) -> WmoLight {
        WmoLight {
            light_type: kind,
            use_atten: true,
            color: [0.5, 0.3, 0.1],
            position,
            intensity,
            attenuation_start: 1.,
            attenuation_end: 2.,
        }
    }
    fn model() -> WmoEnvironmentModel {
        WmoEnvironmentModel {
            skybox: None,
            material_diff_colors: vec![],
            material_ground_types: vec![],
            source_path: "fixture.wmo".into(),
            wmo_id: 1,
            groups: vec![Some(WmoEnvironmentGroup {
                nav: WmoGroupNav {
                    flags: 0,
                    bbox_min: [-10.; 3],
                    bbox_max: [10.; 3],
                    ref_start: 0,
                    ref_count: 0,
                    area_table_id: 0,
                    fog_indices: [0; 4],
                    group_liquid: benilla_formats::NO_GROUP_LIQUID,
                },
                bounds: Some(WmoGroupInfo {
                    interior: true,
                    show_skybox: false,
                    bbox_min: [-10.; 3],
                    bbox_max: [10.; 3],
                }),
                walking_triangles: vec![],
                camera_only_triangles: vec![],
                light_refs: vec![0, 0, 1],
                doodad_refs: vec![0],
                footprint: None,
                liquid: None,
            })],
            portal_vertices: vec![],
            portal_infos: vec![],
            portal_refs: vec![],
            fogs: vec![],
            lights: vec![
                lamp(0, [1., 2., 3.], 2.),
                lamp(1, [0.; 3], 3.),
                lamp(0, [4., 5., 6.], -1.),
            ],
            doodads: vec![WmoDoodad {
                model: "fixture.m2".into(),
                position: [1., 2., 3.],
                orientation: [0., 0., 0., 1.],
                scale: 0.5,
                color: [90, 86, 141, 255],
            }],
            doodad_sets: vec![],
            doodad_owner: vec![Some(0)],
            doodad_groups: vec![vec![0]],
        }
    }
    fn placement() -> WmoPlacement {
        WmoPlacement {
            id: PlacementId(7),
            model: 0,
            name_set: 44,
            transform: transform(),
        }
    }
    fn camera(placements: Vec<PlacementPvs>) -> CameraVerdict {
        CameraVerdict {
            claim: None,
            fog: None,
            liquid: EyeLiquid {
                submersion: benilla_formats::Submersion::Dry,
                depth: 0.,
                eye_z: 0.,
                probe_z: 0.,
            },
            windows: ExteriorWindows::Unrestricted,
            placements,
            terrain_z: None,
        }
    }
    fn pvs(visible: Vec<bool>) -> PlacementPvs {
        PlacementPvs {
            id: PlacementId(7),
            visible,
            interior_fog: vec![],
            liquid_visited: vec![],
            iters: 0,
        }
    }

    #[test]
    fn molt_uses_omni_source_intensity_range_and_all_naming_rooms() {
        let mut model = model();
        model.groups.push(model.groups[0].clone());
        let lights = wmo_placement_lights(&model, &placement());
        assert_eq!(
            lights.len(),
            2,
            "spot skipped, zero-intensity omni still authored"
        );
        let first = &lights[0];
        assert_eq!(first.position, Vec3::new(6., 26., 28.));
        assert_eq!(first.intensity, 8. * std::f32::consts::PI);
        assert_eq!(
            first.range, 48.,
            "MOLT attenEnd is not this selection radius"
        );
        assert_eq!(first.color, [0.5, 0.3, 0.1]);
        assert_eq!(&*first.room.as_ref().unwrap().groups, &[0, 1]);
        assert_eq!(lights[1].intensity, 0.);
        assert!(lights[1].room.is_none(), "no MOLR ref is source ungated");
        assert_eq!(
            lights[1].owner_placement,
            Some(PlacementId(7)),
            "lifetime is independent from room gating"
        );
        let no_placement = camera(vec![]);
        let frame = WorldLightFrame::new(&no_placement);
        assert!(
            !frame.resolve(first).room_admitted,
            "missing named placement refuses a light, unlike geometry"
        );
        assert!(frame.resolve(&lights[1]).room_admitted);
        let dark = camera(vec![pvs(vec![false, false])]);
        assert!(!WorldLightFrame::new(&dark).resolve(first).room_admitted);
        let second_room = camera(vec![pvs(vec![false, true])]);
        assert!(
            WorldLightFrame::new(&second_room)
                .resolve(first)
                .room_admitted
        );
        let seam = camera(vec![pvs(vec![])]);
        assert!(
            WorldLightFrame::new(&seam).resolve(first).room_admitted,
            "resident index seam follows drawn_by"
        );
        let mut no_instance = model;
        no_instance.wmo_id = 0;
        assert!(wmo_placement_lights(&no_instance, &placement())[0]
            .room
            .is_none());
    }

    #[test]
    fn modd_fold_retains_duplicate_molr_omnis_and_uses_authored_header_center() {
        let model = model();
        let prepared = PreparedWmoLighting::new(&model).unwrap();
        let prop = prepared.doodad(&placement(), 0).unwrap();
        assert_eq!(prop.world.translation, [6., 26., 28.]);
        assert_eq!(prop.world.scale, [1.; 3]);
        let PropLight::Interior {
            ambient,
            diffuse,
            lights,
        } = &prop.light
        else {
            panic!("interior base")
        };
        assert_eq!(
            lights.len(),
            2,
            "source repeated MOLR is not silently deduped; spot filtered"
        );
        assert_eq!(lights[0].pos, Vec3::new(6., 26., 28.));
        assert_eq!(lights[0].color_i, [1., 0.6, 0.2]);
        assert_eq!(lights[0].atten_end, 2.);
        let bounds = M2Bounds {
            sphere_radius: 5.,
            bbox_min: [0.; 3],
            bbox_max: [2., 4., 6.],
            vert_max_from_origin: 9.,
            ring_footprint: 1.,
            pivot_z: None,
            stand_box_z: 2.,
            swim_pivot_drop: 0.,
        };
        let m2 = StaticM2LightInput {
            lights: vec![],
            bounds: Some(bounds),
        };
        let (_, center) = m2_fade(&m2.bounds, 1.);
        assert_eq!(center, Vec3::new(-2., 3., -1.));
        let expected = fold_interior_probe(*ambient, *diffuse, Vec3::new(4., 29., 27.), lights);
        assert_eq!(prop.probe(&m2).unwrap(), expected);
        let source_missing_header = StaticM2LightInput {
            lights: vec![],
            bounds: None,
        };
        assert!(m2_fade(&None, 1.).0.is_infinite());
        assert_eq!(
            prop.probe(&source_missing_header).unwrap(),
            fold_interior_probe(*ambient, *diffuse, Vec3::new(6., 26., 28.), lights)
        );
        assert!(prepared.doodad(&placement(), 99).is_none());
    }

    #[test]
    fn m2_static_lights_use_casts_and_rest_def_not_bone_pivot_or_live_pose() {
        let def = M2Light {
            light_type: 1,
            bone: 4,
            position: [1., 2., 3.],
            ambient_color: [1.; 3],
            ambient_intensity: 9.,
            diffuse_color: [0.7, 0.4, 0.2],
            diffuse_intensity: 3.,
            attenuation_start: 0.,
            attenuation_end: 1.,
            bone_z: [0., 0., 1.],
            visibility_off: false,
        };
        let mut off = def;
        off.visibility_off = true;
        let mut ambient = def;
        ambient.light_type = 0;
        let records = vec![def, off, ambient]
            .into_iter()
            .map(|def| DecodedModelLight {
                def,
                bone_pivot: [999.; 3],
            })
            .collect::<Vec<_>>();
        let lights = placed_m2_lights(&records, &transform(), None);
        assert_eq!(lights.len(), 1);
        assert_eq!(lights[0].position, Vec3::new(6., 26., 28.));
        assert_eq!(lights[0].intensity, 12. * std::f32::consts::PI);
        assert_eq!(lights[0].color, def.diffuse_color);
        assert_eq!(lights[0].range, 48.);
    }

    #[test]
    fn typed_empty_source_is_distinct_from_a_failed_m2_decode() {
        assert!(StaticM2LightInput::from_m2(&[]).is_err());
        assert!(StaticM2LightInput::from_m2(b"unavailable").is_err());
        let decoded = StaticM2LightInput {
            lights: Vec::new(),
            bounds: None,
        };
        assert!(placed_m2_lights(&decoded.lights, &transform(), None).is_empty());
        assert!(m2_fade(&decoded.bounds, 1.).0.is_infinite());
    }
}

impl StaticM2LightInput {
    pub fn from_metadata(metadata: &serde_json::Value) -> Result<Self> {
        ensure!(
            metadata["source_model_lighting_version"].as_u64() == Some(1),
            "source M2 lighting transport version missing/mismatched"
        );
        ensure!(
            metadata["source_model_lighting_status"].as_str() == Some("ready"),
            "source M2 lighting unavailable: {}",
            metadata["source_model_lighting_status"]
        );
        ensure!(
            metadata["source_model_lighting_space"].as_str() == Some("wow_model_local"),
            "source M2 lighting coordinate contract missing"
        );
        let lights = serde_json::from_value(
            metadata
                .get("source_model_lights")
                .context("source M2 lights field missing")?
                .clone(),
        )
        .context("decode source M2 lights")?;
        let bounds = serde_json::from_value(
            metadata
                .get("source_model_bounds")
                .context("source M2 header bounds field missing")?
                .clone(),
        )
        .context("decode source M2 header bounds")?;
        Ok(Self { lights, bounds })
    }
}
