//! Source surface.rs and interior.rs audio/area queries. The listener's 1.7 yd
//! render-ray claim is deliberately different from the body's faces-only room.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::body::{LightAttach, UnitRoomClaim};
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WmoInteriorKeys {
    pub wmo_id: u32,
    pub name_set: u32,
    pub group_area_id: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnitSurface {
    /// The host has not installed/sampled the body. Never call this outdoors.
    #[default]
    Unknown,
    Outdoors,
    /// A claimed building never retries on ADT when its render-face ray misses.
    Wmo(Option<u32>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioEnvironmentFrame {
    /// Actual installed root, absolute source-render coordinates.
    pub feet_absolute_render: [f32; 3],
    pub unit_surface: UnitSurface,
    /// Positive water depth under the same Unit subject, not camera submersion.
    pub unit_water_depth: Option<f32>,
    pub listener_interior: Option<WmoInteriorKeys>,
    /// The distinct feet + 0.1 faces-only query for AreaTable inheritance.
    pub area_interior: Option<WmoInteriorKeys>,
}

impl PreparedEnvironment {
    /// Benilla world_point::nearest_liquid_per_class scans all resident ADT and WMO
    /// footprints around the embodied player, independent of camera/room ownership.
    pub fn nearby_liquid_sounds(&self, wow: [f32; 3]) -> [Option<(u8, [f32; 3])>; 4] {
        const RADIUS: f32 = 9.;
        let [x, y, z] = wow;
        let mut best: [Option<(f32, usize, u8, [f32; 3])>; 4] = [None; 4];
        let mut visit = |i: usize| {
            let liquid = &self.liquids[i];
            if liquid.xy_bounds().is_none() {
                return;
            }
            let point = liquid.nearest_point_wow(x, y);
            let d = (point[0] - x).powi(2) + (point[1] - y).powi(2) + (point[2] - z).powi(2);
            let nibble = self.liquid_sound_nibbles[i];
            let slot = &mut best[(nibble & 3) as usize];
            if d <= RADIUS * RADIUS
                && slot.is_none_or(|(distance, index, ..)| (d, i) < (distance, index))
            {
                *slot = Some((d, i, nibble, point));
            }
        };
        // The full 18-yard search square fits within a cell width (33 1/3 yd),
        // so its corners cover every touched bucket. Preserve source order on ties.
        let corners = [
            [x - RADIUS, y - RADIUS],
            [x + RADIUS, y - RADIUS],
            [x - RADIUS, y + RADIUS],
            [x + RADIUS, y + RADIUS],
        ];
        if let [Some(a), Some(b), Some(c), Some(d)] =
            corners.map(|[cx, cy]| self.liquid_index.over(cx, cy))
        {
            let buckets = [a, b, c, d];
            for (i, bucket) in buckets.iter().enumerate() {
                if !buckets[..i]
                    .iter()
                    .any(|other| std::ptr::eq(*other, *bucket))
                {
                    bucket.iter().copied().for_each(&mut visit);
                }
            }
        } else {
            (0..self.liquids.len()).for_each(visit);
        }
        best.map(|hit| hit.map(|(_, _, nibble, point)| (nibble, point)))
    }

    /// Consume the actual same-frame body claim. No camera-room substitution,
    /// no movement cadence, no collider-distance approximation.
    pub fn sample_audio_environment(
        &self,
        feet_absolute_render: Vec3,
        unit: Option<UnitRoomClaim>,
    ) -> anyhow::Result<AudioEnvironmentFrame> {
        anyhow::ensure!(
            feet_absolute_render.is_finite(),
            "invalid audio feet position"
        );
        let unit_surface = match unit {
            None => UnitSurface::Unknown,
            Some(unit) => match unit.room() {
                None => UnitSurface::Outdoors,
                Some(room) => {
                    let (_, inst) = self
                        .instances
                        .iter()
                        .find(|(id, _)| *id == room.instance)
                        .ok_or_else(|| anyhow::anyhow!("audio unit room placement unavailable"))?;
                    let model = &self.raw.wmo_models[inst.model as usize];
                    let index = &self.footprints[inst.model as usize];
                    // surface::SurfaceUnderfoot: exact position-cast float-safety lift.
                    let local = inst
                        .world_from_local
                        .inverse()
                        .transform_point3(feet_absolute_render + Vec3::Y * 0.1);
                    let terrain = super::super::lighting::footprint_scan(
                        model,
                        index,
                        render_to_wow(local),
                        false,
                        Some(room.group as usize),
                    )
                    .and_then(|(_, _, _, material)| {
                        model.material_ground_types.get(material as usize).copied()
                    });
                    UnitSurface::Wmo(terrain)
                }
            },
        };
        let terrain = |p: Vec3| self.terrain_height_under(render_to_wow(p));
        // Exact track_area_interior: 0x8 alone, no portal crossing, no body reach.
        let placements: Vec<_> = self.instances.iter().map(|(id, i)| (*id, i)).collect();
        let area_interior = super::super::body::nearest_claim(
            &self.models,
            &placements,
            &terrain,
            feet_absolute_render + Vec3::Y * 0.1,
            LightAttach::DownRay,
            EXTERIOR,
        )
        .filter(|(claim, ..)| !claim.outdoor)
        .map(|(claim, model, inst, ..)| keys(model, inst, claim.group));
        // Exact track_current_interior loop: portal tie scoring and shared depth
        // across placements are inherited from down_ray_seeds_scored.
        let eye_world = feet_absolute_render + Vec3::Y * 1.7;
        let terrain = terrain(eye_world);
        let mut best: Option<(f32, Option<WmoInteriorKeys>)> = None;
        for (_, inst) in &self.instances {
            let Some(model) = self.models.get(inst.model as usize) else {
                continue;
            };
            let local_from_world = inst.world_from_local.inverse();
            let eye_local = render_to_wow(local_from_world.transform_point3(eye_world));
            let terrain_local = terrain.map(|z| terrain_z_local(&local_from_world, eye_world, z));
            let shared = best.as_ref().map(|(d, _)| *d);
            let (seeds, depth) = down_ray_seeds_scored(model, eye_local, terrain_local, shared);
            let Some(depth) = depth else { continue };
            let claim = seeds.in_group.map(|gi| keys(model, inst, gi));
            best = Some((depth, claim));
        }
        Ok(AudioEnvironmentFrame {
            feet_absolute_render: feet_absolute_render.to_array(),
            unit_surface,
            unit_water_depth: self.sample_unit_water_depth(feet_absolute_render, unit),
            listener_interior: best.and_then(|(_, claim)| claim),
            area_interior,
        })
    }

    /// Water under the unit's body claim. The splash reader only needs this
    /// indexed liquid query, without the listener, area or material rays.
    pub fn sample_unit_water_depth(
        &self,
        feet_absolute_render: Vec3,
        unit: Option<UnitRoomClaim>,
    ) -> Option<f32> {
        let liquid_claim = match unit {
            None => LiquidClaim::Unknown,
            Some(unit) => match unit.room() {
                Some(room) => LiquidClaim::Inside {
                    room,
                    flooded: self
                        .instances
                        .iter()
                        .find(|(id, _)| *id == room.instance)
                        .and_then(|(_, i)| i.flooded.get(room.group as usize).copied())
                        .flatten(),
                },
                None => LiquidClaim::Outdoors,
            },
        };
        let wow = render_to_wow(feet_absolute_render);
        let candidates = self.liquid_index.over(wow[0], wow[1]);
        let count = candidates.map_or(self.liquids.len(), <[usize]>::len);
        let liquids = (0..count).map(|i| &self.liquids[candidates.map_or(i, |indices| indices[i])]);
        source_liquid::water_surface_at(liquids, wow, liquid_claim)
            .map(|height| height - feet_absolute_render.y)
            .filter(|depth| *depth > 0.)
    }
}

fn keys(model: &WmoModel, inst: &WmoPortalInstance, group: usize) -> WmoInteriorKeys {
    WmoInteriorKeys {
        wmo_id: model.wmo_id,
        name_set: u32::from(inst.name_set),
        group_area_id: model.group_nav.get(group).map_or(0, |g| g.area_table_id),
    }
}
