//! Immutable admission bounds for the retained source streams, never pick hits.
use super::PickMeshRef;
use glam::{Affine3A, Mat4, Vec3};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
struct Bounds {
    min: [f64; 3],
    max: [f64; 3],
}
impl Bounds {
    fn empty() -> Self {
        Self {
            min: [f64::INFINITY; 3],
            max: [f64::NEG_INFINITY; 3],
        }
    }
    fn include(&mut self, p: [f64; 3]) {
        for axis in 0..3 {
            self.min[axis] = self.min[axis].min(p[axis]);
            self.max[axis] = self.max[axis].max(p[axis]);
        }
    }
    fn valid(self) -> bool {
        (0..3).all(|a| {
            self.min[a].is_finite() && self.max[a].is_finite() && self.min[a] <= self.max[a]
        })
    }
    fn admits(self, origin: Vec3, direction: Vec3) -> bool {
        if !self.valid() || !origin.is_finite() || !direction.is_finite() {
            return true;
        }
        let (mut near, mut far) = (0_f64, f64::INFINITY);
        for axis in 0..3 {
            let (o, d) = (f64::from(origin[axis]), f64::from(direction[axis]));
            // Retain the final ray/triangle-arithmetic margin of source_pick.
            let pad = 8.
                * f64::from(f32::EPSILON)
                * o.abs()
                    .max(self.min[axis].abs())
                    .max(self.max[axis].abs())
                    .max(1.);
            let (lo, hi) = (self.min[axis] - pad, self.max[axis] + pad);
            if d == 0. {
                if o < lo || o > hi {
                    return false;
                }
            } else {
                let (a, b) = ((lo - o) / d, (hi - o) / d);
                near = near.max(a.min(b));
                far = far.min(a.max(b));
                if far < near {
                    return false;
                }
            }
        }
        true
    }
}

#[derive(Debug)]
struct BoneEnvelope {
    bone: u16,
    raw: Bounds,
    halo: Bounds,
}

#[derive(Debug)]
struct SkinEnvelope {
    bones: Vec<BoneEnvelope>,
    positive_sum_min: f64,
    positive_sum_max: f64,
    has_zero_sum: bool,
    position_abs: [f64; 3],
    normal_abs: Option<[f64; 3]>,
}

/// Built once from an immutable batch. Pair only with that batch's unchanged
/// streams. False is a proven miss; true always continues the original cast.
#[derive(Debug)]
pub struct PickEnvelope {
    rigid_raw: Option<Bounds>,
    rigid_halo: Option<Bounds>,
    skin: Option<SkinEnvelope>,
}
impl PickEnvelope {
    pub fn new(mesh: PickMeshRef<'_>) -> Self {
        Self {
            rigid_raw: rigid_bounds(mesh, false),
            rigid_halo: rigid_bounds(mesh, true),
            skin: SkinEnvelope::new(mesh),
        }
    }

    pub fn admits_rigid(
        &self,
        world: Affine3A,
        origin: Vec3,
        direction: Vec3,
        inflate: bool,
    ) -> bool {
        let Some(bounds) = (if inflate {
            self.rigid_halo
        } else {
            self.rigid_raw
        }) else {
            return true;
        };
        let determinant = world.matrix3.determinant();
        if !world.is_finite() || !determinant.is_finite() || determinant == 0. {
            return true;
        }
        let inverse = world.inverse();
        bounds.admits(
            inverse.transform_point3(origin),
            inverse.transform_vector3(direction),
        )
    }

    pub fn admits_posed(
        &self,
        palette: &[Mat4],
        origin: Vec3,
        direction: Vec3,
        inflate: bool,
    ) -> bool {
        self.skin
            .as_ref()
            .and_then(|skin| skin.bounds(palette, inflate))
            .is_none_or(|bounds| bounds.admits(origin, direction))
    }
}

fn rigid_bounds(mesh: PickMeshRef<'_>, inflate: bool) -> Option<Bounds> {
    if mesh.positions.is_empty()
        || !mesh.pivot.is_finite()
        || (inflate && mesh.normals.len() != mesh.positions.len())
    {
        return None;
    }
    let mut bounds = Bounds::empty();
    for (index, p) in mesh.positions.iter().enumerate() {
        // Exactly the old rigid arithmetic, including its pivot/halo order.
        let mut p = Vec3::from(*p) - mesh.pivot;
        if inflate {
            p += Vec3::from(mesh.normals[index]);
        }
        if !p.is_finite() {
            return None;
        }
        bounds.include(p.to_array().map(f64::from));
    }
    Some(bounds)
}

impl SkinEnvelope {
    fn new(mesh: PickMeshRef<'_>) -> Option<Self> {
        if mesh.positions.is_empty()
            || mesh.joints.len() != mesh.positions.len()
            || mesh.weights.len() != mesh.positions.len()
        {
            return None;
        }
        let halo_valid = mesh.normals.len() == mesh.positions.len()
            && mesh.normals.iter().flatten().all(|x| x.is_finite());
        let mut normal_abs = halo_valid.then_some([0_f64; 3]);
        let mut position_abs = [0_f64; 3];
        let mut bones = BTreeMap::<u16, BoneEnvelope>::new();
        let (mut sum_min, mut sum_max, mut has_zero) = (f64::INFINITY, 0_f64, false);
        for (index, p) in mesh.positions.iter().enumerate() {
            if !p.iter().all(|x| x.is_finite()) {
                return None;
            }
            let p = p.map(f64::from);
            let normal = halo_valid.then(|| mesh.normals[index].map(f64::from));
            for axis in 0..3 {
                position_abs[axis] = position_abs[axis].max(p[axis].abs());
                if let (Some(abs), Some(n)) = (&mut normal_abs, normal) {
                    abs[axis] = abs[axis].max(n[axis].abs());
                }
            }
            let weights = mesh.weights[index];
            // Negative/NaN inputs keep the legacy effective-positive-weight cast.
            if weights.iter().any(|w| !w.is_finite() || *w < 0.) {
                return None;
            }
            let sum: f64 = weights.iter().map(|w| f64::from(*w)).sum();
            if sum == 0. {
                has_zero = true;
            } else {
                sum_min = sum_min.min(sum);
                sum_max = sum_max.max(sum);
            }
            for (joint, weight) in mesh.joints[index].iter().zip(weights) {
                if weight <= 0. {
                    continue;
                }
                let bone = bones.entry(*joint).or_insert_with(|| BoneEnvelope {
                    bone: *joint,
                    raw: Bounds::empty(),
                    halo: Bounds::empty(),
                });
                bone.raw.include(p);
                if let Some(n) = normal {
                    bone.halo.include(std::array::from_fn(|a| p[a] + n[a]));
                }
            }
        }
        Some(Self {
            bones: bones.into_values().collect(),
            positive_sum_min: sum_min,
            positive_sum_max: sum_max,
            has_zero_sum: has_zero,
            position_abs,
            normal_abs,
        })
    }

    fn bounds(&self, palette: &[Mat4], inflate: bool) -> Option<Bounds> {
        let normal_abs = if inflate { self.normal_abs? } else { [0.; 3] };
        let mut bounds = Bounds::empty();
        let mut matrix_abs = [[0_f64; 4]; 4];
        for bone in &self.bones {
            let matrix = palette.get(usize::from(bone.bone))?.to_cols_array_2d();
            if !matrix.iter().flatten().all(|v| v.is_finite())
                || matrix[0][3] != 0.
                || matrix[1][3] != 0.
                || matrix[2][3] != 0.
                || matrix[3][3] != 1.
            {
                return None;
            }
            for column in 0..4 {
                for row in 0..4 {
                    matrix_abs[column][row] =
                        matrix_abs[column][row].max(f64::from(matrix[column][row]).abs());
                }
            }
            let local = if inflate { bone.halo } else { bone.raw };
            if !local.valid() {
                return None;
            }
            // Each output axis is a linear function over the local box. Its
            // extrema are the sum of the independent input-axis extrema;
            // evaluating all eight corners adds no tighter information.
            for row in 0..3 {
                let (mut lo, mut hi) = (0_f64, 0_f64);
                for column in 0..3 {
                    let coefficient = f64::from(matrix[column][row]);
                    let a = coefficient * local.min[column];
                    let b = coefficient * local.max[column];
                    lo += a.min(b);
                    hi += a.max(b);
                }
                let translation = f64::from(matrix[3][row]);
                bounds.min[row] = bounds.min[row].min(lo + translation);
                bounds.max[row] = bounds.max[row].max(hi + translation);
            }
        }
        if !self.bones.is_empty() {
            if !bounds.valid() {
                return None;
            }
            // Convex combinations lie in this union. The old cast does not
            // normalize weights, so scale by the full positive S interval.
            // Four endpoint products are necessary for negative coordinates.
            for axis in 0..3 {
                let values = [
                    bounds.min[axis] * self.positive_sum_min,
                    bounds.min[axis] * self.positive_sum_max,
                    bounds.max[axis] * self.positive_sum_min,
                    bounds.max[axis] * self.positive_sum_max,
                ];
                bounds.min[axis] = values.into_iter().fold(f64::INFINITY, f64::min);
                bounds.max[axis] = values.into_iter().fold(f64::NEG_INFINITY, f64::max);
            }
        }
        if self.has_zero_sum {
            bounds.include([0.; 3]);
        }
        if !bounds.valid() {
            return None;
        }

        // Each mixed matrix coefficient has <=4 products/adds. Its error is
        // bounded by gamma_8*T + underflow, then the position/normal dots and
        // halo addition require <64*u*A overall. Use 256*EPSILON (u<=EPSILON)
        // and a MIN_POSITIVE allowance for possible denormal flushing, leaving
        // ample room for these f64 axis/interval calculations as well.
        // A uses |p| and |normal| SEPARATELY: p+n cancellation must not erase
        // the error of the original separately evaluated matrix products.
        let limit = f64::from(f32::MAX);
        let abs_sum =
            self.position_abs.into_iter().sum::<f64>() + normal_abs.into_iter().sum::<f64>() + 2.;
        for column in matrix_abs {
            for value in column {
                if value * self.positive_sum_max > limit / 32. {
                    return None;
                }
            }
        }
        for axis in 0..3 {
            let magnitude = self.positive_sum_max
                * (matrix_abs[3][axis]
                    + (0..3)
                        .map(|a| matrix_abs[a][axis] * (self.position_abs[a] + normal_abs[a]))
                        .sum::<f64>());
            // No early rejection if f32 intermediates could overflow.
            if !magnitude.is_finite() || magnitude > limit / 64. {
                return None;
            }
            let pad = 256. * f64::from(f32::EPSILON) * magnitude
                + 256. * f64::from(f32::MIN_POSITIVE) * abs_sum;
            bounds.min[axis] -= pad;
            bounds.max[axis] += pad;
        }
        bounds.valid().then_some(bounds)
    }
}

#[cfg(test)]
#[path = "envelope_tests.rs"]
mod tests;
