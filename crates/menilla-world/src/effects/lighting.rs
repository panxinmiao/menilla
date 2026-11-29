//! Source emitter light ownership and the independent geometry-particle model lane.
//! Pinned particles/sim.rs::fold_committed_light and particles/model.rs.
use super::*;
use menilla_assets::effects::FxLighting;
use menilla_assets::{
    model_lighting::{vertex_point_lighting, ModelLightHeader, PackedPointLight},
    model_material::{MaterialContext, ModelMaterialContract},
};
use std::sync::Arc;

#[derive(Clone)]
pub struct SourceEffectFrame {
    pub header: ModelLightHeader,
    pub points: Arc<[PackedPointLight]>,
    pub origin: Vec3,
    pub statics: Arc<BTreeMap<String, SourceEffectMaterial>>,
}
impl SourceEffectFrame {
    pub fn new(
        header: ModelLightHeader, points: impl Into<Arc<[PackedPointLight]>>, origin: Vec3,
    ) -> Self {
        Self {
            header,
            points: points.into(),
            origin,
            statics: Default::default(),
        }
    }
    pub fn with_statics(mut self, statics: BTreeMap<String, SourceEffectMaterial>) -> Self {
        self.statics = Arc::new(statics);
        self
    }
}

/// A placed model's source law, prepared by the same world probe owner as its
/// regular mesh siblings. These immutable draw rows do not own another table.
#[derive(Clone, Copy)]
pub struct SourceEffectMaterial {
    pub family: f32,
    pub interior: bool,
    pub interior_fog: bool,
    pub probe: [[f32; 4]; 7],
}

/// Scene and committed are mutually exclusive. GL clamps vertex RGB only
/// after the committed multiplication; alpha never participates in this fold.
pub fn quad_light(batch: &mut FxBatch, lit: bool, committed: Option<[f32; 3]>) {
    if !lit {
        return;
    }
    if let Some(mul) = committed {
        for vertex in &mut batch.vertices {
            for (value, light) in vertex.color.iter_mut().zip(mul) {
                *value = (*value * light).clamp(0., 1.);
            }
        }
    } else {
        batch.lighting = Some(FxLighting::scene());
    }
}

/// Geometry particles are world-root ChildDraw models in the source. They
/// always use ShadeSel::Lit and their OWN normal, never the owner's room probe
/// or the quad's N=world-up approximation. Point light is a source vertex term;
/// the shared source model shader saturates its primary before interpolation.
pub fn geometry_light(
    batch: &mut FxBatch,
    source: &RenderSubmesh,
    world: Mat4,
    tint: [f32; 4],
    frame: Option<&SourceEffectFrame>,
) {
    let contract = ModelMaterialContract::from_mesh(source, MaterialContext::default());
    let normal_matrix = world.inverse().transpose();
    let normals: Vec<_> = source
        .positions
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let n = normal_matrix.transform_vector3(Vec3::from_array(
                source.normals.get(i).copied().unwrap_or([0., 1., 0.]),
            ));
            if n.length_squared() > 1e-12 {
                n.normalize().to_array()
            } else {
                [0.; 3]
            }
        })
        .collect();
    let points = normals
        .iter()
        .zip(&batch.vertices)
        .map(|(n, v)| {
            frame.map_or([0.; 4], |f| {
                vertex_point_lighting(
                    &contract.uniforms,
                    &f.points,
                    Vec3::from_array(v.position) + f.origin,
                    Vec3::from_array(*n),
                    world.w_axis.truncate() + f.origin,
                )
                .to_array()
            })
        })
        .collect();
    batch.blend = match contract.blend {
        menilla_assets::model_material::ModelBlendState::Replace => FxBlend::Opaque,
        menilla_assets::model_material::ModelBlendState::Alpha => FxBlend::Alpha,
        menilla_assets::model_material::ModelBlendState::Add => FxBlend::NoAlphaAdd,
        menilla_assets::model_material::ModelBlendState::Mod => FxBlend::ModelMultiply,
        menilla_assets::model_material::ModelBlendState::Mod2x => FxBlend::Mod2x,
    };
    batch.depth_write = contract.depth_write;
    batch.depth_test = contract.depth_test;
    batch.two_sided = contract.two_sided;
    let mut lighting = FxLighting::model(contract, normals, points, tint);
    lighting.sampler1 = source
        .stage1
        .as_ref()
        .map_or(0, |s| usize::from(s.wrap_x) | (usize::from(s.wrap_y) << 1));
    batch.lighting = Some(lighting);
}

pub fn particle_fog(batch: &mut FxBatch, flags: u32, blend: bf::ParticleBlend) {
    let policy = if flags & 8 != 0 {
        0.
    } else if matches!(blend, bf::ParticleBlend::Add) {
        2.
    } else {
        1.
    };
    let light = batch.lighting.get_or_insert_with(FxLighting::unlit);
    light.rows[8][2] = policy;
}

pub fn model_mesh_light(
    batch: &mut FxBatch,
    mesh: &Mesh,
    palette: &[Mat4],
    transform: Mat4,
    seq: Option<usize>,
    time: f32,
    age: f32,
    frame: Option<&SourceEffectFrame>,
    material: Option<&SourceEffectMaterial>,
) {
    let source = &mesh.source;
    let world = transform * pose::basis();
    let mut rgb = source
        .rgb_anim
        .as_ref()
        .map_or([1.; 3], |a| a.sample(a.clock(time, age as f64)));
    if let Some(a) = source.rgb_seq.as_ref().and_then(|a| a.seq(seq)) {
        rgb = pose::sample_key(a, time, age as f64, [1.; 3]);
    }
    let alpha = source
        .alpha_anim
        .as_ref()
        .map_or(1., |a| a.sample(seq, time, age as f64));
    // The source MaterialTint loop and MeshTag alpha are not vertex colour.
    // Keeping them distinct matters to the fixed-function saturation order.
    for (i, v) in batch.vertices.iter_mut().enumerate() {
        v.color = source.vertex_colors.get(i).copied().unwrap_or([1.; 4]);
    }
    geometry_light(batch, source, world, [rgb[0], rgb[1], rgb[2], alpha], frame);
    let light = batch.lighting.as_mut().expect("model light attached");
    light.texture1 = mesh.stage1_texture;
    let mut contract = ModelMaterialContract::from_mesh(source, MaterialContext::default());
    if let Some(material) = material {
        contract.uniforms.sun_scale[0] = material.family;
        contract.uniforms.model_flags[2] = if material.interior { 1. } else { 0. };
        light.rows[2][0] = material.family;
        light.rows[1][2] = contract.uniforms.model_flags[2];
        light.rows[8][3] = if material.interior_fog { 1. } else { 0. };
        light.rows[9..16].copy_from_slice(&material.probe);
    }
    let normal_world = world.inverse().transpose();
    for i in 0..light.normals.len() {
        let raw = Vec3::from_array(source.normals.get(i).copied().unwrap_or([0., 1., 0.]));
        let local = if let (Some(js), Some(ws)) = (source.joints.get(i), source.weights.get(i)) {
            let mut skin = Mat4::ZERO;
            for (&j, &w) in js.iter().zip(ws) {
                if w > 0. {
                    skin += palette.get(j as usize).copied().unwrap_or(Mat4::IDENTITY) * w;
                }
            }
            let n = skin.inverse().transpose().transform_vector3(raw);
            if n.length_squared() > 1e-12 {
                n.normalize()
            } else {
                Vec3::ZERO
            }
        } else {
            raw
        };
        let n = normal_world.transform_vector3(local);
        let n = if n.length_squared() > 1e-12 {
            n.normalize()
        } else {
            Vec3::ZERO
        };
        light.normals[i] = n.to_array();
        light.points[i] = frame.map_or([0.; 4], |f| {
            vertex_point_lighting(
                &contract.uniforms,
                &f.points,
                Vec3::from_array(batch.vertices[i].position) + f.origin,
                n,
                transform.w_axis.truncate() + f.origin,
            )
            .to_array()
        });
    }
}

#[cfg(test)]
mod source_mesh_lighting_contract {
    use super::*;
    #[test]
    fn committed_fold_clamps_product_preserves_alpha_and_unlit_is_unchanged() {
        let mut b = FxBatch {
            vertices: vec![FxVertex {
                color: [0.75, 0.5, 2., 0.3],
                ..Default::default()
            }],
            ..Default::default()
        };
        quad_light(&mut b, false, Some([4., 0.5, 0.]));
        assert_eq!(b.vertices[0].color, [0.75, 0.5, 2., 0.3]);
        quad_light(&mut b, true, Some([4., 0.5, 0.]));
        assert_eq!(b.vertices[0].color, [1., 0.25, 0., 0.3]);
        assert!(b.lighting.is_none());
        quad_light(&mut b, true, None);
        assert_eq!(b.lighting.as_ref().unwrap().rows[8][0], 1.);
    }
    #[test]
    fn geometry_retains_rotated_normals_and_point_light_uses_instance_anchor() {
        let src = RenderSubmesh {
            positions: vec![[0.; 3], [1., 0., 0.]],
            normals: vec![[0., 0., 1.], [0., 0., 0.]],
            ..Default::default()
        };
        let world = Mat4::from_rotation_x(0.6);
        let mut b = FxBatch {
            vertices: vec![FxVertex::default(); 2],
            ..Default::default()
        };
        geometry_light(&mut b, &src, world, [0.3, 0.4, 0.5, 0.6], None);
        let l = b.lighting.unwrap();
        assert!(Vec3::from_array(l.normals[0]).abs_diff_eq(world.transform_vector3(Vec3::Z), 1e-6));
        assert_eq!(l.normals[1], [0.; 3]);
        assert_eq!(l.rows[2][0], 1.);
        assert_eq!(l.rows[7], [0.3, 0.4, 0.5, 0.6]);
    }
}
