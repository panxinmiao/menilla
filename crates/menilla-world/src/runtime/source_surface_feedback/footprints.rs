use super::*;
use menilla_assets::source_blob_shadow::DecalFrame;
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
        for pool in [&mut self.own, &mut self.shared] {
            while pool.front().is_some_and(|p| now - p.spawned >= LIFETIME) {
                pool.pop_front();
            }
        }
        let Some(receivers) = receivers else { return };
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
            let mirror = p.side == b'R';
            if !receivers.project(
                &mut raw,
                &frame,
                |_| 1.,
                |x, z| {
                    let [u, v] = frame.rect_uv(x, z);
                    [if mirror { 1. - u } else { u }, v]
                },
            ) {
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
