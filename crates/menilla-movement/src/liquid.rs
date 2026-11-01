//! Source liquid geometry queries with Myth-independent host inputs.
//!
//! Ported from benilla 7a403d0506fc4958f9aedb1f358d8032e3720240:
//! `benilla-world/src/liquid/query.rs` and `benilla-assets/src/coords.rs`.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//!
//! The original grid, scope, bilinear, margins and selection arithmetic is kept.
//! Bevy entities become explicit stable placement IDs; transforms are explicit
//! glam SRT data with the source scale/rotation/translation evaluation order.
//! Callers must provide the actual camera/player/unit room claim. This module
//! does not discover rooms, classify an absent room as outdoors, parse liquid
//! files, or install a renderer/simulation system.
//!
//! Preserved upstream differences: outdoors excludes exterior WMO pools;
//! unclassified subjects admit both surface sources; the ambient emitter uses
//! a footprint-box clamp. `liquid_at` applies flooded-room overrides, whereas
//! `submersion_claim_at` and the source camera probe do not. These are source
//! behaviors, not claims that the full original WoW client behaves identically.

use benilla_formats::{LiquidKind, LiquidMesh, Submersion};
use glam::{Quat, Vec3};

/// Stable identity of one loaded placement, including a generation if reused.
/// Do not use a model path or a group index: two instances of one WMO differ.
pub use benilla_formats::environment::PlacementId;

/// One absolute group index in a particular loaded placement.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct WmoRoom {
    pub instance: PlacementId,
    pub group: u16,
}

/// Explicit affine SRT in the source render axes (-WoW Y, WoW Z, -WoW X).
/// Translation is absolute, not relative to a battlefield's local origin.
/// SRT order matches Bevy 0.18.1 Transform::transform_point exactly. Keeping
/// separate factors avoids changing rounding by first multiplying matrices.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PlacementTransform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}
impl PlacementTransform {
    pub const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    };
    pub fn from_translation(translation: Vec3) -> Self {
        Self {
            translation,
            ..Self::IDENTITY
        }
    }
    pub fn transform_point(&self, mut point: Vec3) -> Vec3 {
        point = self.scale * point;
        point = self.rotation * point;
        point += self.translation;
        point
    }
}

/// Source axis rotation; coordinates stay in yards and winding is preserved.
fn wow_to_render(p: [f32; 3]) -> Vec3 {
    Vec3::new(-p[1], p[2], -p[0])
}
fn render_to_wow(p: Vec3) -> [f32; 3] {
    [-p.z, -p.x, p.y]
}

/// Where a surface came from and, for WMO liquid, whose room it is: the scope key for
/// [`liquid_at`]. The reference's terrain query `0x69b6d0` tries the map-object leg `0x69b520`
/// first, which moves the point into each map-object's own space before sampling MLIQ, then the
/// ADT; the camera probe `0x6809c0` samples the current group's MLIQ (`0x6b9f10`) when
/// `[0xc7b748]` names a containing map-object, else the ADT query (`0x6723d0` → `0x69b6d0`).
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub enum LiquidSource {
    /// An ADT map-chunk surface (MCLQ).
    AdtChunk,
    /// A WMO group's surface (MLIQ), with the room that owns it and that room's floor.
    WmoGroup(WmoPool),
}

/// A WMO pool's scope: `owner` bounds its footprint to one placement, `floor` to one storey.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub struct WmoPool {
    /// The room this pool belongs to; `None` for a placement that spawned no `WmoPortalInstance`
    /// (no portals, no `WMOAreaTable` identity), which no interior claim can then reach.
    pub owner: Option<WmoRoom>,
    /// World WoW Z of the owning group's bounding-box floor: the pool claims no subject below it.
    /// The reference's per-group box test (`0x6a4e00`) never picks an interior group: it skips
    /// every group whose flags match its mask, and its one caller passes `0x2000`, the interior
    /// flag (`0x69b570` → `0x69b575`). This floor bounds interior and exterior pools alike, in Z
    /// only, since wet cells reach up to 25 yd outside their group's box in XY (Ahn'Qiraj,
    /// Stratholme). `NEG_INFINITY` for unknown bounds, so a missing box fails open.
    pub floor: f32,
}

impl WmoPool {
    /// The pool's scope under a placement `transform`: the floor is the lowest of the box's eight
    /// transformed corners, since a rotated box's lowest corner is not its `bbox_min`.
    pub fn new(
        owner: Option<WmoRoom>,
        transform: &PlacementTransform,
        bounds: Option<&benilla_formats::WmoGroupInfo>,
    ) -> Self {
        let Some(g) = bounds else {
            return Self {
                owner,
                floor: f32::NEG_INFINITY,
            };
        };
        let mut floor = f32::INFINITY;
        for x in [g.bbox_min[0], g.bbox_max[0]] {
            for y in [g.bbox_min[1], g.bbox_max[1]] {
                for z in [g.bbox_min[2], g.bbox_max[2]] {
                    // Bevy's +Y is WoW's +Z, so a transformed corner's `y` is its height.
                    floor = floor.min(transform.transform_point(wow_to_render([x, y, z])).y);
                }
            }
        }
        Self { owner, floor }
    }
}

/// Whose liquid answers for a subject: the player's room (the player room claim), the camera eye's
/// (the camera interior claim, the reference's `[0xc7b748]`) or a remote unit's own.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum LiquidClaim {
    /// In the open world: only the ADT's MCLQ answers.
    Outdoors,
    /// Inside this placed building: only that placement's MLIQ answers.
    Inside {
        room: WmoRoom,
        /// The room's whole-group submersion override: its MOGP `groupLiquid` when not the `0xf`
        /// sentinel. The group probe `0x6b9f10` reads it first and, when set, hits unconditionally:
        /// the raw value as the kind, `FLT_MAX` as the height, no Z compare and no MLIQ test. None
        /// of the 13 groups that set it has an MLIQ; it floods the Deeprun Tram's submerged
        /// sections, the Prison Oubliette and two MD caves.
        flooded: Option<LiquidKind>,
    },
    /// No claim yet (a subject's first frame, before its tracker runs): both sources answer.
    Unknown,
}

impl LiquidClaim {
    /// A claim on a room with no whole-group override, for callers with no placement to read.
    #[cfg(test)]
    pub fn inside(room: WmoRoom) -> Self {
        Self::Inside {
            room,
            flooded: None,
        }
    }
}

/// One liquid surface of any kind as the queries see it: its grid in world WoW space, placement
/// baked in, with its XY bounds, source and kind. Wet-or-dry and the surface height both come from
/// the cell containing the XY; the box is only a cheap reject.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WaterChunkInfo {
    min_x: f32,
    max_x: f32,
    min_y: f32,
    max_y: f32,
    source: LiquidSource,
    kind: LiquidKind,
    grid: LiquidGrid,
}

/// A surface's vertex grid in world WoW space and its lattice basis. A MODF placement is affine, so
/// the XY positions stay `origin + i·u + j·v` (to 0.0005 yd on Blackrock's rotated 55×82 grid) and
/// a world XY inverts to a cell with one 2×2 solve.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct LiquidGrid {
    cols: usize,
    rows: usize,
    /// Vertex positions, world WoW, row-major `j·cols + i`.
    positions: Vec<[f32; 3]>,
    /// Per-cell liquid coverage, row-major over `(cols−1) × (rows−1)`.
    wet: Vec<bool>,
    /// Grid vertex `(0, 0)`, XY.
    origin: [f32; 2],
    /// World XY step per `+1` in `i` / in `j`, over the full span (`(last − first)/n`): one
    /// adjacent pair's f32 error at world magnitude drifts 0.02 yd across Blackrock's 54 cells.
    u: [f32; 2],
    v: [f32; 2],
    /// `1/det` of the `[u v]` basis; `None` when degenerate in XY, where queries use the bounds.
    inv_det: Option<f32>,
    /// The highest wet vertex: the degenerate fallback only, never the surface of a sampled grid.
    fallback_z: f32,
}

/// How far outside the grid, in cells, a query still snaps in, so a lake's rim is wet on a tie.
const GRID_EDGE_TOLERANCE: f32 = 1e-3;

impl LiquidGrid {
    /// The wet cell containing this world XY and the in-cell fractions `(i, j, fx, fy)`. A grid is
    /// sparse (MLIQ tile nibble `0xf` is a hole, MCLQ likewise), so its box spans dry ground: one
    /// Stormwind MLIQ box, 95 × 80 yd, covers a canal and the dry tunnel beside it.
    fn wet_cell_at(&self, x: f32, y: f32) -> Option<(usize, usize, f32, f32)> {
        let (cells_x, cells_y) = (self.cols.checked_sub(1)?, self.rows.checked_sub(1)?);
        let inv_det = self.inv_det?;
        // Invert the lattice basis: p − origin = a·u + b·v, solved in cell units.
        let (dx, dy) = (x - self.origin[0], y - self.origin[1]);
        let a = (dx * self.v[1] - dy * self.v[0]) * inv_det;
        let b = (self.u[0] * dy - self.u[1] * dx) * inv_det;
        let snap = |t: f32, cells: usize| -> Option<(usize, f32)> {
            if t < -GRID_EDGE_TOLERANCE || t > cells as f32 + GRID_EDGE_TOLERANCE {
                return None;
            }
            // The last cell owns its far edge, so `t == cells` lands in cell `cells−1` at f = 1.
            let idx = (t.floor().max(0.0) as usize).min(cells - 1);
            Some((idx, (t - idx as f32).clamp(0.0, 1.0)))
        };
        let (i, fx) = snap(a, cells_x)?;
        let (j, fy) = snap(b, cells_y)?;
        self.wet.get(j * cells_x + i)?.then_some((i, j, fx, fy))
    }

    /// The surface height (WoW Z) in a cell: the bilinear over its four corners, as `0x6b7500`
    /// lerps along one axis and then the other.
    fn height_in_cell(&self, i: usize, j: usize, fx: f32, fy: f32) -> f32 {
        let z = |i: usize, j: usize| self.positions[j * self.cols + i][2];
        let t1 = z(i, j) + (z(i + 1, j) - z(i, j)) * fx;
        let t2 = z(i, j + 1) + (z(i + 1, j + 1) - z(i, j + 1)) * fx;
        t1 + (t2 - t1) * fy
    }

    /// The `(lowest, highest)` wet vertex, for the `/liquid` instrument.
    fn wet_z_range(&self) -> (f32, f32) {
        let Some(cells_x) = self.cols.checked_sub(1) else {
            return (self.fallback_z, self.fallback_z);
        };
        let mut lo = f32::MAX;
        for cell in (0..self.wet.len()).filter(|&c| self.wet[c]) {
            let (i, j) = (cell % cells_x, cell / cells_x);
            for (di, dj) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                lo = lo.min(self.positions[(j + dj) * self.cols + i + di][2]);
            }
        }
        (lo.min(self.fallback_z), self.fallback_z)
    }
}

impl WaterChunkInfo {
    /// The source FoamPatch admission: water/ocean only, not fullbright lava/slime.
    pub fn foam_enabled(&self) -> bool {
        !self.kind.is_fullbright()
    }
    /// The grid's highest wet vertex, which the upstream real-data tests shows is not the surface.
    #[cfg(test)]
    pub fn chunk_max_z(&self) -> f32 {
        self.grid.fallback_z
    }

    /// A footprint from a world-space grid of `cols × rows` positions and one wet flag per cell;
    /// bounds and fallback height come from the wet cells' corners only.
    pub fn new(
        source: LiquidSource,
        kind: LiquidKind,
        grid: [usize; 2],
        positions: Vec<[f32; 3]>,
        wet: Vec<bool>,
    ) -> Self {
        // Mismatched dimensions make an empty grid that claims nothing and walks nothing.
        let [cols, rows] = grid;
        let sane = cols >= 2
            && rows >= 2
            && positions.len() == cols * rows
            && wet.len() == (cols - 1) * (rows - 1);
        if !sane {
            return WaterChunkInfo {
                min_x: f32::MAX,
                max_x: f32::MIN,
                min_y: f32::MAX,
                max_y: f32::MIN,
                source,
                kind,
                grid: LiquidGrid {
                    cols: 0,
                    rows: 0,
                    positions: Vec::new(),
                    wet: Vec::new(),
                    origin: [0.0; 2],
                    u: [0.0; 2],
                    v: [0.0; 2],
                    inv_det: None,
                    fallback_z: f32::MIN,
                },
            };
        }
        let (mut min_x, mut max_x) = (f32::MAX, f32::MIN);
        let (mut min_y, mut max_y) = (f32::MAX, f32::MIN);
        let mut fallback_z = f32::MIN;
        for cell in (0..wet.len()).filter(|&c| wet[c]) {
            let (i, j) = (cell % (cols - 1), cell / (cols - 1));
            for (di, dj) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = positions[(j + dj) * cols + i + di];
                min_x = min_x.min(p[0]);
                max_x = max_x.max(p[0]);
                min_y = min_y.min(p[1]);
                max_y = max_y.max(p[1]);
                fallback_z = fallback_z.max(p[2]);
            }
        }
        // The span-derived basis; a plane on edge has no XY area and leaves `inv_det` `None`.
        let origin = [positions[0][0], positions[0][1]];
        let step = |far: [f32; 3], n: usize| {
            [
                (far[0] - origin[0]) / n as f32,
                (far[1] - origin[1]) / n as f32,
            ]
        };
        let u = step(positions[cols - 1], cols - 1);
        let v = step(positions[(rows - 1) * cols], rows - 1);
        let det = u[0] * v[1] - u[1] * v[0];
        WaterChunkInfo {
            min_x,
            max_x,
            min_y,
            max_y,
            source,
            kind,
            grid: LiquidGrid {
                cols,
                rows,
                positions,
                wet,
                origin,
                u,
                v,
                inv_det: (det.abs() > 1e-9).then(|| 1.0 / det),
                fallback_z,
            },
        }
    }

    /// The surface height (WoW Z) at a WoW-space XY, `None` where dry: the one wet-or-dry question,
    /// answered by the containing cell's bilinear, never by the grid's highest vertex.
    pub fn surface_z_at(&self, x: f32, y: f32) -> Option<f32> {
        if !self.contains(x, y) {
            return None; // the bounding box is the cheap reject
        }
        match self.grid.wet_cell_at(x, y) {
            Some((i, j, fx, fy)) => Some(self.grid.height_in_cell(i, j, fx, fy)),
            // A grid that cannot be inverted answers its whole box at the highest wet vertex: a
            // wrong "dry" drops a player through a lake.
            None if self.grid.inv_det.is_none() => Some(self.grid.fallback_z),
            None => None,
        }
    }

    /// Is this WoW-space XY inside the wet footprint's box?
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.min_x && x <= self.max_x && y >= self.min_y && y <= self.max_y
    }

    /// The wet footprint's XY box, `None` for an empty grid: what the spatial index
    /// buckets by.
    pub fn xy_bounds(&self) -> Option<[[f32; 2]; 2]> {
        (self.min_x <= self.max_x && self.min_y <= self.max_y)
            .then_some([[self.min_x, self.min_y], [self.max_x, self.max_y]])
    }

    /// Does this surface answer for a subject holding `claim` at WoW height `z`? The pool floor
    /// ([`WmoPool::floor`]) holds under every claim, `Unknown` included.
    fn answers(&self, claim: LiquidClaim, z: f32) -> bool {
        match (claim, self.source) {
            (_, LiquidSource::WmoGroup(pool)) if z < pool.floor => false,
            (LiquidClaim::Unknown, _) => true,
            (LiquidClaim::Outdoors, LiquidSource::AdtChunk) => true,
            (LiquidClaim::Outdoors, LiquidSource::WmoGroup(_)) => false,
            (LiquidClaim::Inside { .. }, LiquidSource::AdtChunk) => false,
            (LiquidClaim::Inside { room, .. }, LiquidSource::WmoGroup(pool)) => {
                pool.owner.is_some_and(|o| o.instance == room.instance)
            }
        }
    }

    /// The room this surface belongs to, for the instruments; `None` for ADT and unowned liquid.
    pub fn owner(&self) -> Option<WmoRoom> {
        match self.source {
            LiquidSource::AdtChunk => None,
            LiquidSource::WmoGroup(pool) => pool.owner,
        }
    }

    /// Does this WoW-space XY box overlap the wet footprint's box?
    pub fn overlaps(&self, lo_x: f32, hi_x: f32, lo_y: f32, hi_y: f32) -> bool {
        hi_x >= self.min_x && lo_x <= self.max_x && hi_y >= self.min_y && lo_y <= self.max_y
    }

    /// Call `f` with every wet cell's four world WoW corners `[tl, tr, bl, br]`, for the foam clip.
    pub fn for_each_wet_cell(&self, mut f: impl FnMut([[f32; 3]; 4])) {
        let g = &self.grid;
        let Some(cells_x) = g.cols.checked_sub(1) else {
            return;
        };
        for cell in (0..g.wet.len()).filter(|&c| g.wet[c]) {
            let (i, j) = (cell % cells_x, cell / cells_x);
            let p = |di: usize, dj: usize| g.positions[(j + dj) * g.cols + i + di];
            f([p(0, 0), p(1, 0), p(0, 1), p(1, 1)]);
        }
    }

    /// The ambient loop's emitter target: the XY clamped into the footprint's box, at the surface's
    /// height there, or the highest wet vertex over a hole. The reference uses the nearest liquid
    /// cell; this clamp approximates it.
    pub fn nearest_point_wow(&self, x: f32, y: f32) -> [f32; 3] {
        let cx = x.clamp(self.min_x, self.max_x);
        let cy = y.clamp(self.min_y, self.max_y);
        [
            cx,
            cy,
            self.surface_z_at(cx, cy).unwrap_or(self.grid.fallback_z),
        ]
    }
}

/// A surface's [`WaterChunkInfo`], its grid carried into world WoW space by `transform`:
/// `IDENTITY` for MCLQ, whose positions are already absolute (the axis round trip is exact), the
/// MODF placement for model-local WMO liquid.
pub fn wet_footprint(
    lq: &LiquidMesh,
    transform: &PlacementTransform,
    source: LiquidSource,
) -> WaterChunkInfo {
    let positions: Vec<[f32; 3]> = lq
        .positions
        .iter()
        .map(|&p| world_wow(transform, p))
        .collect();
    WaterChunkInfo::new(
        source,
        lq.kind,
        [lq.grid[0] as usize, lq.grid[1] as usize],
        positions,
        lq.wet.clone(),
    )
}

fn world_wow(transform: &PlacementTransform, local: [f32; 3]) -> [f32; 3] {
    render_to_wow(transform.transform_point(wow_to_render(local)))
}

/// The liquid a query landed in: its surface height (WoW Z) and kind.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub struct LiquidHit {
    pub surface_z: f32,
    pub kind: LiquidKind,
}

/// The liquid over a WoW-space position under `claim`: the shared query of swimming, submersion,
/// wading and the enter-water sounds. `Inside` reads only that placement's MLIQ and `Outdoors`
/// only MCLQ. The reference's terrain query `0x69b6d0` reads the map-object leg first (`0x69b6ec`
/// → `0x69b520` → `0x6a4e00`, exterior groups only), then the ADT, so an outdoor subject in an
/// exterior group's pool reads that pool, which `Outdoors` here never does. Where surfaces stack,
/// the lowest at this XY wins, the one a subject between them is in.
pub fn liquid_at<'a>(
    liquids: impl Iterator<Item = &'a WaterChunkInfo>,
    wow: [f32; 3],
    claim: LiquidClaim,
) -> Option<LiquidHit> {
    // The whole-group override answers first and alone, as `0x6b9f10` reads it before any grid;
    // as one more candidate, `min_by` would hand the room to any lower sibling pool.
    if let LiquidClaim::Inside {
        flooded: Some(kind),
        ..
    } = claim
    {
        return Some(LiquidHit {
            surface_z: f32::MAX,
            kind,
        });
    }
    liquids
        .filter(|w| w.answers(claim, wow[2]))
        .filter_map(|w| {
            w.surface_z_at(wow[0], wow[1]).map(|surface_z| LiquidHit {
                surface_z,
                kind: w.kind,
            })
        })
        .min_by(|a, b| a.surface_z.total_cmp(&b.surface_z))
}

/// Every loaded footprint containing this WoW XY, one line each: the `/liquid` chat instrument.
/// Each line names the surface's owner and floor, whether the claim admits it, the cell and height
/// sampled and the surface's Z range, so a wrong claim and a wrong height read apart.
pub fn describe_at<'a>(
    liquids: impl Iterator<Item = &'a WaterChunkInfo>,
    wow: [f32; 3],
    claim: LiquidClaim,
) -> Vec<String> {
    // A flooded room has no footprint to list, so the override gets a line of its own.
    let mut lines = Vec::new();
    if let LiquidClaim::Inside {
        room,
        flooded: Some(kind),
    } = claim
    {
        lines.push(format!(
            "WHOLE-GROUP OVERRIDE g{} ◀ YOURS {kind:?} — the ROOM is submerged (MOGP groupLiquid, \
             no MLIQ grid): surface FLT_MAX, no Z bound, nothing below to sample",
            room.group,
        ));
    }
    let mut out: Vec<(f32, String)> = liquids
        .filter(|w| w.contains(wow[0], wow[1]))
        .map(|w| {
            let z = w.surface_z_at(wow[0], wow[1]);
            let (lo, hi) = w.grid.wet_z_range();
            let here = match (z, w.grid.wet_cell_at(wow[0], wow[1])) {
                (Some(z), Some((i, j, fx, fy))) => format!(
                    "WET-CELL surface z {z:.2} ({:+.2} over feet)  cell [{i},{j}] +({fx:.2},{fy:.2})",
                    z - wow[2]
                ),
                (Some(z), None) => format!(
                    "no-grid (bounds fallback) surface z {z:.2} ({:+.2} over feet)",
                    z - wow[2]
                ),
                (None, _) => "box-only (dry here)".to_string(),
            };
            // The floor too, or a pool rejected for its storey reads like another building's.
            let owner = match w.source {
                LiquidSource::AdtChunk => "AdtChunk".to_string(),
                LiquidSource::WmoGroup(pool) => match pool.owner {
                    Some(o) => format!(
                        "WmoGroup {:?} g{} floor {:.2}",
                        o.instance, o.group, pool.floor
                    ),
                    None => "WmoGroup (unowned)".to_string(),
                },
            };
            (
                z.unwrap_or(hi),
                format!(
                    "{owner} {} {:?} {here}  grid z [{lo:.2}..{hi:.2}]  xy [{:.0}..{:.0}, {:.0}..{:.0}]",
                    if w.answers(claim, wow[2]) {
                        "◀ YOURS"
                    } else {
                        "· other room"
                    },
                    w.kind,
                    w.min_x,
                    w.max_x,
                    w.min_y,
                    w.max_y,
                ),
            )
        })
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    lines.extend(out.into_iter().map(|(_, line)| line));
    lines
}

/// Every surface height over `wow`'s XY that the claim admits, above or below the subject, for the
/// effect lane's water-side test (`particles::sim::far_side_of_water_at`).
pub fn surfaces_at<'a>(
    liquids: impl Iterator<Item = &'a WaterChunkInfo> + 'a,
    wow: [f32; 3],
    claim: LiquidClaim,
) -> impl Iterator<Item = f32> + 'a {
    liquids
        .filter(move |w| w.answers(claim, wow[2]))
        .filter_map(move |w| w.surface_z_at(wow[0], wow[1]))
}

/// [`liquid_at`] over the water kinds only, for the wade splash, footstep depth and spline depth;
/// swimming and the submerged atmosphere take every kind.
pub fn water_surface_at<'a>(
    water: impl Iterator<Item = &'a WaterChunkInfo>,
    wow: [f32; 3],
    claim: LiquidClaim,
) -> Option<f32> {
    liquid_at(water.filter(|w| !w.kind.is_fullbright()), wow, claim).map(|h| h.surface_z)
}

// No wade constant: wading is the complement of swimming (`player::swim_enter_depth`).

/// The eye's accept margin on the water kinds, `z < surface + 0.01` strict (`0x69b6d0`, compared
/// at `0x69ba23` against the f32 `0x3c23d70a` at `0x8029d0`); the WMO magma/slime compare has none.
const SUBMERSION_EPS: f32 = 0.01;

/// The submerged atmosphere a liquid kind selects.
fn submersion_of(kind: LiquidKind) -> benilla_formats::Submersion {
    use benilla_formats::Submersion;
    match kind {
        LiquidKind::Still | LiquidKind::Rapids => Submersion::Water,
        // Ocean alone runs the depth ramp; only ADT MCLQ authors it (`(b & 0x0f) & 3 == 1`).
        LiquidKind::Ocean => Submersion::Ocean,
        LiquidKind::Magma => Submersion::Magma,
        LiquidKind::Slime => Submersion::Slime,
    }
}

/// The verdict alone, for tests: [`submersion_claim_at`] without the height.
#[cfg(test)]
pub fn submersion_at<'a>(
    liquids: impl Iterator<Item = &'a WaterChunkInfo>,
    wow: [f32; 3],
    claim: LiquidClaim,
) -> benilla_formats::Submersion {
    submersion_claim_at(liquids, wow, claim).map_or_else(Default::default, |(s, _)| s)
}

/// The liquid a WoW position is submerged in and that surface's height, one pass for both, as the
/// reference's probe writes the pair (`0x680a87`/`0x680ab0`). Every admitted kind counts; the
/// position must be under a wet cell's bilinear surface, as `0x69b6d0` samples its 9×9 grid, and
/// where surfaces stack the lowest one over the position wins.
pub fn submersion_claim_at<'a>(
    liquids: impl Iterator<Item = &'a WaterChunkInfo>,
    wow: [f32; 3],
    claim: LiquidClaim,
) -> Option<(benilla_formats::Submersion, f32)> {
    liquids
        .filter(|w| w.answers(claim, wow[2]))
        .filter_map(|w| {
            let z = w.surface_z_at(wow[0], wow[1])?;
            let eps = if w.kind.is_fullbright() {
                0.0
            } else {
                SUBMERSION_EPS
            };
            (wow[2] < z + eps).then_some((z, submersion_of(w.kind)))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(z, s)| (s, z))
}

/// How far the near rectangle's lowest corner sits below the eye, `≤ 0` yd: `eye_z + drop` is the
/// reference's probe height `min(eye.z, corner[0..3].z)`, its corners built from NDC z = −1
/// (`0x5c43b0`).
pub fn lowest_near_corner_drop(rotation: Quat, fov: f32, aspect: f32, near: f32) -> f32 {
    let half_h = (fov * 0.5).tan() * near;
    let half_w = half_h * aspect;
    let mut drop: f32 = 0.0;
    for sx in [-1.0, 1.0] {
        for sy in [-1.0, 1.0] {
            drop = drop.min((rotation * Vec3::new(sx * half_w, sy * half_h, -near)).y);
        }
    }
    drop
}

/// Projection data used by the source camera probe. FOV is vertical radians;
/// near is in yards. Other projection kinds sample the eye itself upstream.
#[derive(Clone, Copy, Debug)]
pub enum CameraProjection {
    Perspective { fov_y: f32, aspect: f32, near: f32 },
    Other,
}

/// Same-frame camera inputs. `eye_wow` must include the battlefield origin;
/// rotation is in source render axes. No player position is substituted.
#[derive(Clone, Copy, Debug)]
pub struct CameraProbe {
    pub eye_wow: [f32; 3],
    pub rotation: Quat,
    pub projection: CameraProjection,
}

/// Source verdict and its scalars, calculated together. This is only returned
/// after the caller has supplied a camera and an explicit room claim.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EyeLiquid {
    pub submersion: Submersion,
    /// Surface minus probe Z, clamped to zero; not surface minus eye Z.
    pub depth: f32,
    /// Absolute WoW eye Z, the ocean lighting ramp's input.
    pub eye_z: f32,
    pub probe_z: f32,
}

/// Pure computational body of the pinned `detect_submersion` system. Scheduling,
/// camera selection, room classification and diagnostics are host responsibilities.
/// As upstream, this calls `submersion_claim_at` directly: the flooded whole-group
/// override in `liquid_at` is deliberately not invented here.
pub fn detect_submersion<'a>(
    liquids: impl Iterator<Item = &'a WaterChunkInfo>,
    camera: CameraProbe,
    claim: LiquidClaim,
) -> EyeLiquid {
    let eye = camera.eye_wow;
    let probe_z = match camera.projection {
        CameraProjection::Perspective {
            fov_y,
            aspect,
            near,
        } => eye[2] + lowest_near_corner_drop(camera.rotation, fov_y, aspect, near),
        CameraProjection::Other => eye[2],
    };
    let verdict = submersion_claim_at(liquids, [eye[0], eye[1], probe_z], claim);
    EyeLiquid {
        submersion: verdict.map(|(s, _)| s).unwrap_or_default(),
        depth: verdict.map_or(0.0, |(_, z)| (z - probe_z).max(0.0)),
        eye_z: eye[2],
        probe_z,
    }
}

#[cfg(test)]
#[path = "source_liquid/reference_fixtures.rs"]
mod reference_fixtures;
#[cfg(test)]
#[path = "source_liquid/tests.rs"]
mod tests;
