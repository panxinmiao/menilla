//! Original WMO minimap containment, portal window and per-group tile grid.
//! Adapted from benilla 7a403d05 minimap/interior.rs and minimap_grid.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use anyhow::{Context, Result, ensure};
use menilla_movement::room_column::{ColumnCandidates, ColumnGrid};
use myth::prelude::{Quat, Vec3};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};

struct Portal {
    group: usize,
    vertices: Vec<[f32; 3]>,
}
struct Room {
    source: String,
    instance: u64,
    index: usize,
    flags: u32,
    position: Vec3,
    rotation: Quat,
    scale: Vec3,
    min: [f32; 3],
    max: [f32; 3],
    floors: Vec<[[f32; 3]; 3]>,
    floor_bounds: Option<FloorBounds>,
    floor_columns: Option<ColumnGrid>,
    portals: Vec<Portal>,
}
struct FloorBounds {
    min: [f32; 2],
    max: [f32; 2],
}
impl FloorBounds {
    fn new(floors: &[[[f32; 3]; 3]]) -> Option<Self> {
        let mut min = [f64::INFINITY; 2];
        let mut max = [f64::NEG_INFINITY; 2];
        for &[a, b, c] in floors {
            if a.into_iter().chain(b).chain(c).any(|v| !v.is_finite()) {
                return None;
            }
            let ab = b[2] - c[2];
            let ac = a[0] - c[0];
            let cb = c[0] - b[0];
            let ca = a[2] - c[2];
            let det = ab * ac + cb * ca;
            if det.abs() < 1e-7 {
                continue;
            }
            let terms =
                (f64::from(ab) * f64::from(ac)).abs() + (f64::from(cb) * f64::from(ca)).abs();
            let condition = terms / f64::from(det).abs();
            if !condition.is_finite() || condition > 4096. {
                return None;
            }
            for (axis, source) in [0, 2].into_iter().enumerate() {
                let low = f64::from(a[source].min(b[source]).min(c[source]));
                let high = f64::from(a[source].max(b[source]).max(c[source]));
                // Source barycentrics admit each weight down to -1e-5, so
                // their accepted triangle extends beyond its vertex bounds.
                // Keep extra float slack; ill-conditioned floors fail open.
                let pad = 2e-5 * (high - low)
                    + 64.
                        * f64::from(f32::EPSILON)
                        * low.abs().max(high.abs()).max(1.)
                        * condition.max(1.);
                min[axis] = min[axis].min(low - pad);
                max[axis] = max[axis].max(high + pad);
            }
        }
        Some(Self {
            min: min.map(|v| (v as f32).next_down()),
            max: max.map(|v| (v as f32).next_up()),
        })
    }
    fn contains(&self, p: Vec3) -> bool {
        p.x >= self.min[0] && p.x <= self.max[0] && p.z >= self.min[1] && p.z <= self.max[1]
    }
}
fn floor_columns(floors: &[[[f32; 3]; 3]]) -> Option<ColumnGrid> {
    // Index the same conservative bounds as the room-level rejection. In
    // particular, vertex bounds alone would omit source barycentric edges.
    // Unbounded faces stay in the grid's original always-tested residue.
    ColumnGrid::build_with_optional_bounds(floors.len(), |i| {
        let triangle = &floors[i];
        let bounds = FloorBounds::new(std::slice::from_ref(triangle))?;
        if bounds.min.iter().chain(&bounds.max).all(|v| v.is_finite())
            && bounds.min.iter().zip(&bounds.max).all(|(a, b)| a <= b)
        {
            return Some((bounds.min, bounds.max));
        }
        let [a, b, c] = *triangle;
        let det = (b[2] - c[2]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[2] - c[2]);
        // Finite vertical/degenerate faces return None before floor()
        // reads the query. Keep their original indices in harmless vertex
        // bounds instead of disabling the useful floors' whole index.
        (det.abs() < 1e-7).then(|| {
            (
                [0, 2].map(|axis| a[axis].min(b[axis]).min(c[axis])),
                [0, 2].map(|axis| a[axis].max(b[axis]).max(c[axis])),
            )
        })
    })
}
enum FloorCandidates<'a> {
    Indexed(ColumnCandidates<'a>),
    Linear(std::ops::Range<usize>),
}
impl Iterator for FloorCandidates<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Indexed(candidates) => candidates.next(),
            Self::Linear(candidates) => candidates.next(),
        }
    }
}
impl Room {
    fn query_candidates(&self, feet: Vec3, ground: f32) -> FloorCandidates<'_> {
        // Preserve the original arithmetic for non-finite query inputs too.
        match self
            .floor_columns
            .as_ref()
            .filter(|_| feet.is_finite() && ground.is_finite())
        {
            Some(columns) => FloorCandidates::Indexed(columns.candidates(feet.x, feet.z)),
            None => FloorCandidates::Linear(0..self.floors.len()),
        }
    }
    fn local(&self, p: [f32; 3]) -> Vec3 {
        self.position + self.rotation * (Vec3::new(-p[1], p[2], -p[0]) * self.scale)
    }
    fn model(&self, p: Vec3) -> [f32; 3] {
        let p = (self.rotation.inverse() * (p - self.position)) / self.scale;
        [-p.z, -p.x, p.y]
    }
    fn same_instance(&self, other: &Self) -> bool {
        self.instance == other.instance && self.source == other.source
    }
}
/// Immutable resident geometry; each UI owns its own containment/window state.
#[derive(Clone)]
pub struct PreparedInterior {
    origin: [f32; 3],
    rooms: Arc<[Room]>,
}
impl PreparedInterior {
    pub fn from_environment(
        environment: &menilla_assets::environment_data::RegionEnvironment,
        origin: [f32; 3],
    ) -> Result<Self> {
        let interior = Interior::from_environment(environment, origin)?;
        Ok(Self {
            origin: interior.origin,
            rooms: interior.rooms,
        })
    }
    pub fn instantiate(&self) -> Interior {
        Interior {
            origin: self.origin,
            rooms: self.rooms.clone(),
            ..Default::default()
        }
    }
}
#[derive(Default)]
pub struct Interior {
    origin: [f32; 3],
    rooms: Arc<[Room]>,
    seed: Option<usize>,
    window: Option<Window>,
    last_query: Option<[u32; 4]>,
}
struct Window {
    seed: usize,
    radius: f32,
    min: [f32; 3],
    max: [f32; 3],
    groups: Vec<usize>,
}
pub struct Tile {
    pub key: String,
    pub corners: [[f32; 2]; 4],
}
pub fn group_axis_grid(extent: f32) -> (u32, f32) {
    let pixels = ((extent / 0.5).max(1.).ceil() as u32)
        .next_power_of_two()
        .clamp(32, 256);
    ((extent / 128.).ceil().max(1.) as u32, pixels as f32 * 0.5)
}
fn stem(path: &str) -> Option<String> {
    let path = path.replace('/', "\\").to_ascii_lowercase();
    Some(
        path.strip_prefix("world\\")?
            .strip_suffix(".wmo")?
            .to_owned(),
    )
}
fn window(p: [f32; 3], radius: f32) -> ([f32; 3], [f32; 3]) {
    let reciprocal = 1. / f64::from(radius);
    let snap = |value: f32, reciprocal: f64| {
        ((f64::from((f64::from(value) * reciprocal) as f32) - 0.5).round_ties_even()
            * f64::from(radius)) as f32
    };
    let (x, y) = (
        snap(p[0], f64::from(reciprocal as f32)),
        snap(p[1], reciprocal),
    );
    ([x, y, p[2] - radius * 0.5], [x + radius, y + radius, p[2]])
}
impl Interior {
    /// Same source transport as the frozen JSON importer, directly from the
    /// resident typed environment. Floors are physical source triangles only.
    pub fn from_environment(
        environment: &menilla_assets::environment_data::RegionEnvironment,
        origin: [f32; 3],
    ) -> Result<Self> {
        let render_origin = menilla_assets::wow_to_myth(origin);
        let mut rooms = Vec::new();
        for placement in &environment.wmo_placements {
            let model = environment
                .wmo_models
                .get(placement.model as usize)
                .context("minimap WMO model slot missing")?;
            ensure!(
                stem(&model.source_path).is_some(),
                "minimap WMO has no source stem"
            );
            let position = Vec3::from_array(placement.transform.translation) - render_origin;
            let rotation = Quat::from_array(placement.transform.rotation);
            let scale = Vec3::from_array(placement.transform.scale);
            ensure!(
                position.is_finite()
                    && rotation.is_finite()
                    && scale.is_finite()
                    && scale.min_element() > 0.,
                "invalid minimap WMO source transform"
            );
            for (index, group) in model.groups.iter().enumerate() {
                let Some(group) = group else {
                    continue;
                };
                let nav = &group.nav;
                let mut portals = Vec::new();
                for reference in model
                    .portal_refs
                    .iter()
                    .skip(nav.ref_start as usize)
                    .take(nav.ref_count as usize)
                {
                    let info = model
                        .portal_infos
                        .get(reference.portal as usize)
                        .context("minimap portal info missing")?;
                    let start = info.start_vertex as usize;
                    let end = start + info.count as usize;
                    let vertices = model
                        .portal_vertices
                        .get(start..end)
                        .context("minimap portal vertices missing")?
                        .to_vec();
                    portals.push(Portal {
                        group: reference.group as usize,
                        vertices,
                    });
                }
                let mut room = Room {
                    source: model.source_path.clone(),
                    instance: placement.id.0,
                    index,
                    flags: nav.flags,
                    position,
                    rotation,
                    scale,
                    min: nav.bbox_min,
                    max: nav.bbox_max,
                    floors: Vec::new(),
                    floor_bounds: None,
                    floor_columns: None,
                    portals,
                };
                room.floors = group
                    .walking_triangles
                    .iter()
                    .map(|triangle| triangle.map(|p| room.local(p).to_array()))
                    .collect();
                room.floor_bounds = FloorBounds::new(&room.floors);
                room.floor_columns = floor_columns(&room.floors);
                rooms.push(room);
            }
        }
        Ok(Self {
            origin,
            rooms: rooms.into(),
            seed: None,
            window: None,
            last_query: None,
        })
    }
    pub fn inside(&self) -> bool {
        self.seed.is_some()
    }
    pub fn parse(region: &Value) -> Result<Self> {
        let origin = serde_json::from_value(region["center_wow"].clone())?;
        let mut rooms = Vec::new();
        if region["loaded"].as_bool() != Some(false) {
            for room in region["wmo_rooms"].as_array().into_iter().flatten() {
                ensure!(
                    room["coordinate_space"] == "region_local",
                    "minimap WMO coordinate space"
                );
                let source = room["source"]
                    .as_str()
                    .context("minimap WMO source missing")?
                    .to_owned();
                ensure!(
                    stem(&source).is_some(),
                    "minimap WMO path has no source stem"
                );
                let position: [f32; 3] = serde_json::from_value(room["position"].clone())?;
                let rotation: [f32; 4] = serde_json::from_value(room["rotation"].clone())?;
                let min: [f32; 3] = serde_json::from_value(room["model_bounds"]["min"].clone())?;
                let max: [f32; 3] = serde_json::from_value(room["model_bounds"]["max"].clone())?;
                ensure!(
                    min.iter()
                        .chain(&max)
                        .chain(&position)
                        .chain(&rotation)
                        .all(|x| x.is_finite()),
                    "non-finite minimap WMO transform"
                );
                let integer = |key: &str| {
                    room[key]
                        .as_u64()
                        .with_context(|| format!("minimap WMO {key} missing"))
                };
                let mut portals = Vec::new();
                for portal in room["portal_connections"]
                    .as_array()
                    .context("minimap WMO portals missing")?
                {
                    portals.push(Portal {
                        group: portal["group"]
                            .as_u64()
                            .context("minimap portal group missing")?
                            as usize,
                        vertices: serde_json::from_value(portal["vertices"].clone())?,
                    });
                }
                let floors: Vec<[[f32; 3]; 3]> =
                    serde_json::from_value(room["floor_triangles"].clone())?;
                let floor_bounds = FloorBounds::new(&floors);
                let floor_columns = floor_columns(&floors);
                rooms.push(Room {
                    source,
                    instance: integer("unique_id")?,
                    index: integer("group_index")? as usize,
                    flags: integer("flags")? as u32,
                    position: Vec3::from_array(position),
                    rotation: Quat::from_array(rotation),
                    scale: Vec3::ONE,
                    min,
                    max,
                    floors,
                    floor_bounds,
                    floor_columns,
                    portals,
                });
            }
        }
        Ok(Self {
            origin,
            rooms: rooms.into(),
            seed: None,
            window: None,
            last_query: None,
        })
    }
    /// Exact floor race, not an AABB or a region-name heuristic. The currently
    /// accepted ground height prevents grass above a buried room claiming it.
    pub fn update(&mut self, feet: Vec3, ground: f32) -> bool {
        let query = [
            feet.x.to_bits(),
            feet.y.to_bits(),
            feet.z.to_bits(),
            ground.to_bits(),
        ];
        // Residency owns immutable floors; identical source inputs reuse the
        // previous exact floor race, including an exterior/no-room verdict.
        if self.last_query == Some(query) {
            return self.seed.is_some();
        }
        self.last_query = Some(query);
        let eye = feet.y + 1.7;
        self.seed = self
            .rooms
            .iter()
            .enumerate()
            .filter_map(|(index, room)| {
                if room
                    .floor_bounds
                    .as_ref()
                    .is_some_and(|bounds| !bounds.contains(feet))
                {
                    return None;
                }
                let height = room
                    .query_candidates(feet, ground)
                    .filter_map(|index| floor(room.floors[index], feet))
                    .filter(|z| *z <= eye && *z >= eye - 1000.)
                    .max_by(f32::total_cmp)?;
                Some((index, height))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .and_then(|(index, height)| {
                (self.rooms[index].flags & 8 == 0 && ground <= height + 0.001).then_some(index)
            });
        if self.seed.is_none() {
            self.window = None;
        }
        self.seed.is_some()
    }
    pub fn evidence(&self) -> Value {
        json!({"room_count":self.rooms.len(),"inside":self.seed.is_some(),"seed":self.seed.map(|i|
            json!({"wmo":self.rooms[i].source,"instance":self.rooms[i].instance,"group":self.rooms[i].index})),
            "drawable_groups":self.window.as_ref().map(|w|w.groups.iter().map(|i|self.rooms[*i].index).collect::<Vec<_>>()),
            "claim":"nearest actual physical floor + exterior/accepted ground race"})
    }
    pub fn tiles(&mut self, feet: Vec3, radius: f32) -> Vec<Tile> {
        let Some(seed) = self.seed else {
            return Vec::new();
        };
        let p = [
            self.origin[0] - feet.z,
            self.origin[1] - feet.x,
            self.origin[2] + feet.y,
        ];
        let holds = self.window.as_ref().is_some_and(|w| {
            w.seed == seed
                && w.radius == radius
                && p[0] > w.min[0]
                && p[0] < w.max[0]
                && p[1] > w.min[1]
                && p[1] < w.max[1]
        });
        if !holds {
            let (min, max) = window(p, radius);
            let mut low = [f32::INFINITY; 3];
            let mut high = [f32::NEG_INFINITY; 3];
            for x in [min[0] - radius, max[0] + radius] {
                for y in [min[1] - radius, max[1] + radius] {
                    for z in [min[2] - radius, max[2] + radius] {
                        let model = self.rooms[seed].model(Vec3::new(
                            self.origin[1] - y,
                            z - self.origin[2],
                            self.origin[0] - x,
                        ));
                        for axis in 0..3 {
                            low[axis] = low[axis].min(model[axis]);
                            high[axis] = high[axis].max(model[axis]);
                        }
                    }
                }
            }
            high[2] = self.rooms[seed].max[2];
            let groups = self.flood(seed, low, high);
            self.window = Some(Window {
                seed,
                radius,
                min,
                max,
                groups,
            });
        }
        let mut order = self.window.as_ref().unwrap().groups.clone();
        let player_z = self.rooms[seed].model(feet)[2];
        let key = |i: usize| {
            if i == seed {
                f32::MAX
            } else {
                (self.rooms[i].min[2] + self.rooms[i].max[2]) * 0.5 - player_z
            }
        };
        order.sort_by(|a, b| key(*a).total_cmp(&key(*b)));
        let mut tiles = Vec::new();
        let pixel_scale = 128. / (1.5 * radius);
        for index in order {
            let room = &self.rooms[index];
            let (nx, sx) = group_axis_grid(room.max[0] - room.min[0]);
            let (ny, sy) = group_axis_grid(room.max[1] - room.min[1]);
            let stem = stem(&room.source).unwrap();
            let stretch = |span: f32| span / (span - 0.5);
            for x in 0..nx {
                for y in 0..ny {
                    let x0 = room.min[0] + x as f32 * sx - if x == 0 { 1. } else { 0. };
                    let x1 = room.min[0] + (x + 1) as f32 * sx + if x + 1 == nx { 1. } else { 0. };
                    let y0 = room.min[1] + y as f32 * sy - if y == 0 { 1. } else { 0. };
                    let y1 = room.min[1] + (y + 1) as f32 * sy + if y + 1 == ny { 1. } else { 0. };
                    let center = [
                        (x0 + x1) * 0.5,
                        (y0 + y1) * 0.5,
                        (room.min[2] + room.max[2]) * 0.5,
                    ];
                    let half_x = (x1 - x0) * 0.5 * stretch(sx);
                    let half_y = (y1 - y0) * 0.5 * stretch(sy);
                    // The source quad's U axis is model +X; V runs along -Y.
                    let corners = [
                        [-half_x, half_y],
                        [half_x, half_y],
                        [half_x, -half_y],
                        [-half_x, -half_y],
                    ]
                    .map(|d| {
                        let p = room.local([center[0] + d[0], center[1] + d[1], center[2]]);
                        [
                            128. + (p.x - feet.x) * pixel_scale,
                            128. + (p.z - feet.z) * pixel_scale,
                        ]
                    });
                    if corners.iter().all(|p| p[0] < 0.)
                        || corners.iter().all(|p| p[0] > 256.)
                        || corners.iter().all(|p| p[1] < 0.)
                        || corners.iter().all(|p| p[1] > 256.)
                    {
                        continue;
                    }
                    tiles.push(Tile {
                        key: format!("{stem}_{:03}_{x:02}_{y:02}.blp", room.index),
                        corners,
                    });
                }
            }
        }
        tiles
    }
    fn flood(&self, seed: usize, lo: [f32; 3], hi: [f32; 3]) -> Vec<usize> {
        let mut visited = BTreeSet::new();
        let mut stack = vec![seed];
        let mut draw = Vec::new();
        while let Some(index) = stack.pop() {
            if !visited.insert(index) {
                continue;
            }
            let room = &self.rooms[index];
            if room.flags & 8 != 0
                || room.min[0] > hi[0]
                || room.max[0] < lo[0]
                || room.min[1] > hi[1]
                || room.max[1] < lo[1]
            {
                continue;
            }
            if room.flags & 0x88 == 0 {
                draw.push(index);
            }
            for portal in &room.portals {
                let mut outside = 0xffu8;
                for p in &portal.vertices {
                    let mut code = 0;
                    for axis in 0..3 {
                        if p[axis] < lo[axis] {
                            code |= 1 << (axis * 2);
                        }
                        if p[axis] > hi[axis] {
                            code |= 1 << (axis * 2 + 1);
                        }
                    }
                    outside &= code;
                }
                if outside != 0 {
                    continue;
                }
                if let Some(next) = self
                    .rooms
                    .iter()
                    .position(|other| room.same_instance(other) && other.index == portal.group)
                {
                    stack.push(next);
                }
            }
        }
        draw
    }
}
fn floor([a, b, c]: [[f32; 3]; 3], p: Vec3) -> Option<f32> {
    let det = (b[2] - c[2]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[2] - c[2]);
    if det.abs() < 1e-7 {
        return None;
    }
    let u = ((b[2] - c[2]) * (p.x - c[0]) + (c[0] - b[0]) * (p.z - c[2])) / det;
    let v = ((c[2] - a[2]) * (p.x - c[0]) + (a[0] - c[0]) * (p.z - c[2])) / det;
    let w = 1. - u - v;
    (u >= -1e-5 && v >= -1e-5 && w >= -1e-5).then_some(u * a[1] + v * b[1] + w * c[1])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floor_broadphase_preserves_source_barycentric_edge_tolerance() {
        let floors = vec![[[0., 2., 0.], [10000., 2., 0.], [0., 2., 10000.]]];
        let bounds = FloorBounds::new(&floors);
        let mut interior = Interior {
            rooms: vec![Room {
                source: "world\\wmo\\edge.wmo".into(),
                instance: 1,
                index: 0,
                flags: 0,
                position: Vec3::ZERO,
                rotation: Quat::IDENTITY,
                scale: Vec3::ONE,
                // Authored bounds do not describe this physical floor.
                min: [5.; 3],
                max: [6.; 3],
                floors,
                floor_bounds: bounds,
                floor_columns: None,
                portals: vec![],
            }]
            .into(),
            ..Default::default()
        };
        for feet in [Vec3::new(-0.075, 2., 100.), Vec3::new(10000.15, 2., -0.075)] {
            assert!(floor(interior.rooms[0].floors[0], feet).is_some());
            assert!(interior.update(feet, 2.));
            assert!(interior.update(feet, 2.));
            assert!(!interior.update(feet, 3.));
        }
        assert!(!interior.update(Vec3::new(-0.3, 2., 100.), 2.));
    }
}

#[cfg(test)]
#[path = "interior_floor_tests.rs"]
mod floor_column_tests;
