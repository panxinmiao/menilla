use super::*;
use crate::runtime::camera::collision::CollisionWorld;
use menilla_assets::{
    effects::{FxTexture, WowEffectPass},
    source_blob_shadow::{DecalFrame, DecalVertex},
};
use std::collections::VecDeque;
const LIFETIME: f32 = 6.;
const OWN_CAP: usize = 64;
const SHARED_CAP: usize = 512;
struct Print {
    verts: Vec<FxVertex>,
    spawned: f32,
    texture: u32,
    anchor: Vec3,
}
#[derive(Default)]
pub(super) struct Footprints {
    own: VecDeque<Print>,
    shared: VecDeque<Print>,
    spawned: u64,
}
fn fade(age: f32) -> f32 {
    let t = 1. - age / LIFETIME;
    if t <= 0. {
        0.
    } else {
        (255. * t).floor().min(127.) / 255.
    }
}
impl Footprints {
    pub(super) fn sync(
        &mut self,
        plants: impl IntoIterator<Item = FootPlant>,
        receivers: Option<&SourceDecalReceivers>,
        origin: Vec3,
        eye: Vec3,
        now: f32,
    ) {
        self.sync_projected(
            receivers.map(|_| plants).into_iter().flatten(),
            origin,
            eye,
            now,
            |out, frame, mirror| {
                if let Some(receivers) = receivers {
                    receivers.project(out, frame, |_| 1., |x, z| stamp_uv(frame, mirror, x, z));
                }
            },
        );
    }

    fn sync_projected(
        &mut self,
        plants: impl IntoIterator<Item = FootPlant>,
        origin: Vec3,
        eye: Vec3,
        now: f32,
        mut project: impl FnMut(&mut Vec<DecalVertex>, &DecalFrame, bool),
    ) {
        for pool in [&mut self.own, &mut self.shared] {
            while pool.front().is_some_and(|p| now - p.spawned >= LIFETIME) {
                pool.pop_front();
            }
        }
        for p in plants {
            let d = |a: f32, b: f32| a as f64 - b as f64;
            let (x, y, z) = (
                d(eye.x, p.point.x),
                d(eye.y, p.point.y),
                d(eye.z, p.point.z),
            );
            if !p.admitted
                || p.hover
                || p.stealth
                || p.ghost
                || (x * x + y * y + z * z) as f32 > 2500.
            {
                continue;
            }
            let (len, wid) = (
                p.spec.length * p.scale.max(0.) * 0.5,
                p.spec.width * p.scale.max(0.) * 0.5,
            );
            if len <= 0. || wid <= 0. {
                continue;
            }
            let frame = DecalFrame {
                center: p.point + origin,
                sin: p.yaw.sin(),
                cos: p.yaw.cos(),
                min_x: -wid,
                max_x: wid,
                min_z: -len,
                max_z: len,
                min_y: -1.,
                max_y: 1.,
            };
            let mut raw = vec![];
            project(&mut raw, &frame, p.side == b'R');
            if raw.is_empty() {
                continue;
            }
            let verts = raw
                .into_iter()
                .map(|v| FxVertex {
                    position: (Vec3::from_array(v.position) - origin).to_array(),
                    uv: v.uv,
                    color: v.color,
                })
                .collect();
            let (pool, cap) = if p.local {
                (&mut self.own, OWN_CAP)
            } else {
                (&mut self.shared, SHARED_CAP)
            };
            if pool.len() >= cap {
                pool.pop_front();
            }
            pool.push_back(Print {
                verts,
                spawned: now,
                texture: p.spec.texture_id,
                anchor: p.point,
            });
            self.spawned += 1;
        }
    }
    pub(super) fn frame(
        &self,
        textures: &SurfaceTextures,
        _origin: Vec3,
        eye: Vec3,
        forward: Vec3,
        now: f32,
    ) -> FxFrame {
        let forward = forward.normalize_or(Vec3::NEG_Z);
        let mut ordered: Vec<_> = self.own.iter().chain(self.shared.iter()).collect();
        ordered.sort_by(|a, b| {
            (-(a.anchor - eye).dot(forward)).total_cmp(&(-(b.anchor - eye).dot(forward)))
        });
        // Alpha prints retain source depth order. Only adjacent equal inks merge, never a global material regroup.
        let mut out = FxFrame::default();
        for p in ordered {
            let Some(&texture) = textures.inks.get(&p.texture) else {
                continue;
            };
            let alpha = fade(now - p.spawned);
            if let Some(last) = out.batches.last_mut().filter(|b| b.texture == texture) {
                let offset = last.vertices.len() as u32;
                last.indices
                    .extend((0..p.verts.len() as u32).map(|i| i + offset));
                last.vertices.extend(p.verts.iter().map(|v| FxVertex {
                    color: [v.color[0], v.color[1], v.color[2], v.color[3] * alpha],
                    ..*v
                }));
            } else {
                let verts = p
                    .verts
                    .iter()
                    .map(|v| FxVertex {
                        color: [v.color[0], v.color[1], v.color[2], v.color[3] * alpha],
                        ..*v
                    })
                    .collect();
                out.batches.push(batch(
                    verts,
                    texture,
                    FxBlend::Alpha,
                    32768,
                    -(p.anchor - eye).dot(forward) - 5.0e4,
                ));
            }
        }
        out
    }
    pub(super) fn diagnostics(&self) -> Value {
        json!({"own":self.own.len(),"shared":self.shared.len(),"spawned":self.spawned,"capacity":[OWN_CAP,SHARED_CAP]})
    }
}
fn stamp_uv(frame: &DecalFrame, mirror: bool, x: f32, z: f32) -> [f32; 2] {
    let [u, v] = frame.rect_uv(x, z);
    [if mirror { 1. - u } else { u }, v]
}

pub(crate) const FOOTPRINT_RUNG: i32 = -50_000;

/// One scene owns the original ink textures and the two lifetime rings.
#[derive(Default)]
pub(crate) struct FootprintDraw {
    prints: Footprints,
    ink_paths: Option<std::collections::HashMap<u32, String>>,
    unavailable: std::collections::BTreeSet<u32>,
    textures: SurfaceTextures,
    pass: Option<WowEffectPass>,
    vertices: usize,
}

impl FootprintDraw {
    pub(crate) fn is_empty(&self) -> bool {
        self.prints.own.is_empty() && self.prints.shared.is_empty()
    }

    pub(crate) fn update(
        &mut self,
        chain: &mut Chain,
        collision: Option<&CollisionWorld>,
        plants: Vec<FootPlant>,
        view: Option<(Vec3, Vec3, Mat4)>,
        now: f32,
    ) {
        self.hide();
        let (eye, forward, vp) = view.unwrap_or((Vec3::ZERO, Vec3::NEG_Z, Mat4::IDENTITY));
        let mut admitted = Vec::new();
        if collision.is_some() && view.is_some() {
            admitted.extend(
                plants
                    .into_iter()
                    .filter(|plant| plant.admitted && self.load_ink(chain, plant.spec.texture_id)),
            );
        }
        self.prints
            .sync_projected(admitted, Vec3::ZERO, eye, now, |raw, frame, mirror| {
                let Some(world) = collision else { return };
                // The footprint box is symmetric and centered on the resolved bone point.
                let (w, l) = (frame.max_x, frame.max_z);
                let bounds = Vec3::new(
                    w * frame.cos.abs() + l * frame.sin.abs(),
                    frame.max_y,
                    l * frame.cos.abs() + w * frame.sin.abs(),
                );
                world.visit_decal_receivers(
                    frame.center - bounds,
                    frame.center + bounds,
                    &mut |tri| {
                        frame.append_triangle(
                            raw,
                            tri,
                            |_| 1.,
                            |x, z| stamp_uv(frame, mirror, x, z),
                        );
                    },
                );
            });
        if let Some(pass) = self.pass.as_mut().filter(|_| view.is_some()) {
            let frame = self
                .prints
                .frame(&self.textures, Vec3::ZERO, eye, forward, now);
            self.vertices = frame.batches.iter().map(|batch| batch.vertices.len()).sum();
            pass.set_frame(frame, vp.to_cols_array_2d());
        }
    }

    pub(crate) fn hide(&mut self) {
        self.vertices = 0;
    }

    pub(crate) fn pass_mut(&mut self) -> Option<&mut WowEffectPass> {
        if self.vertices == 0 {
            return None;
        }
        self.pass.as_mut()
    }

    pub(crate) fn diagnostics(&self) -> Value {
        let mut data = self.prints.diagnostics();
        data["vertices"] = json!(self.vertices);
        data["pass"] = self.pass.as_ref().map_or(Value::Null, WowEffectPass::stats);
        data["last_shared_ink"] = json!(self.prints.shared.back().map(|print| {
            (
                print.texture,
                self.ink_paths
                    .as_ref()
                    .and_then(|paths| paths.get(&print.texture)),
            )
        }));
        data["last_shared_point"] = json!(
            self.prints
                .shared
                .back()
                .map(|print| print.anchor.to_array())
        );
        data
    }

    fn load_ink(&mut self, chain: &mut Chain, id: u32) -> bool {
        if self.textures.inks.contains_key(&id) {
            return true;
        }
        if self.unavailable.contains(&id) {
            return false;
        }
        let paths = self.ink_paths.get_or_insert_with(|| {
            bf::load_footprint_textures(chain).unwrap_or_else(|error| {
                log::warn!("footprint texture catalog: {error:#}");
                Default::default()
            })
        });
        let Some(path) = paths.get(&id) else {
            self.unavailable.insert(id);
            return false;
        };
        match ink_texture(chain, path) {
            Ok(texture) => {
                let slot = self.textures.inks.len();
                self.pass
                    .get_or_insert_with(|| WowEffectPass::new(vec![]))
                    .extend_textures([texture]);
                self.textures.inks.insert(id, slot);
                true
            }
            Err(error) => {
                log::warn!("footprint ink {path}: {error:#}");
                self.unavailable.insert(id);
                false
            }
        }
    }
}

fn ink_texture(chain: &Chain, path: &str) -> Result<FxTexture> {
    use anyhow::Context;
    let decoded = benilla_blp::decode(&chain.read(&format!("{path}.blp"))?)?;
    let mut mips = decoded.mips.into_iter();
    let base = mips.next().context("empty source footprint texture")?;
    Ok(FxTexture {
        width: base.width,
        height: base.height,
        rgba: base.rgba,
        mipmaps: mips.map(|m| m.rgba).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_six_second_byte_fade() {
        assert_eq!(fade(0.), 127. / 255.);
        assert_eq!(fade(3.), 127. / 255.);
        assert_eq!(fade(4.5), 63. / 255.);
        assert_eq!(fade(5.988), 0.);
        assert_eq!(fade(6.), 0.);
    }
}
