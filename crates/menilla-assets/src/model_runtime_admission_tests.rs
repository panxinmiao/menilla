use super::*;
use benilla_formats::{AlphaAnim, AlphaSeq, FogPolicy, ModelBlend, RenderSubmesh, ScalarAnim};

fn animated_alpha() -> MaterialAnimation {
    let mesh = RenderSubmesh {
        positions: vec![],
        normals: vec![],
        uvs: vec![],
        uvs2: vec![],
        indices: vec![],
        texture: None,
        skin_slot: None,
        geoset_id: 0,
        char_slot: None,
        blend: ModelBlend::Opaque,
        wrap_x: false,
        wrap_y: false,
        two_sided: false,
        joints: vec![],
        weights: vec![],
        vertex_colors: vec![],
        interior: false,
        emissive: false,
        icon_slot: false,
        sidn: None,
        window: false,
        additive: false,
        no_depth_write: false,
        no_depth_test: false,
        fog_policy: FogPolicy::Off,
        billboard: None,
        welded_billboard: false,
        alpha_anim: AlphaAnim::new(vec![AlphaSeq {
            color: Some(ScalarAnim {
                period: 1.,
                step: false,
                wrap: true,
                gseq: true,
                keys: vec![(0., 0.), (1., 1.)],
            }),
            weight: None,
        }]),
        uv_anim: None,
        uv_seq: None,
        uv_rot_seq: None,
        uv_scale_seq: None,
        rgb_anim: None,
        rgb_seq: None,
        wmo_batch: None,
        wmo_group: None,
        section: None,
        env_map: false,
        stage1: None,
        combine: 0,
        order: None,
    };
    MaterialAnimation::for_model(&mesh, 0., ModelAnimationKind::Unit, true, false)
}
fn frame(seconds: f64) -> HostFrame {
    HostFrame {
        playing: None,
        scene_seconds: Some(seconds),
    }
}

#[test]
fn hidden_parts_keep_the_global_alpha_attach_clock_without_gpu_publication() {
    let mut scene = Scene::new();
    let node = scene.add_node(Node::new());
    let admission = InstanceAdmission::default();
    assert!(
        admission.admitted(node),
        "UI/portrait and unspecified parts default to admitted"
    );
    admission.set_many([(node, false)]);
    let mut animation = animated_alpha();
    let mut published = Vec::new();
    for seconds in [10., 10.5] {
        let visible = sample_and_publish_material(
            &mut animation,
            seconds,
            frame(seconds),
            true,
            admission.admitted(node),
            |sample| published.push(sample.alpha),
        );
        assert!(!visible);
    }
    assert!(
        published.is_empty(),
        "culled source work is sampled but never touches GPU material state"
    );
    assert_eq!(
        animation.current().alpha,
        0.5,
        "the hidden first sample stamped the real global attach time"
    );
    scene.edit_node(node).set_visible(false);
    admission.set_many([(node, true)]);
    let visible = sample_and_publish_material(
        &mut animation,
        10.75,
        frame(10.75),
        true,
        admission.admitted(node),
        |sample| published.push(sample.alpha),
    );
    assert!(
        visible,
        "readmission is independent of the last frame's hidden node"
    );
    assert_eq!(published, [0.75]);
}

#[test]
fn zero_alpha_recovers_without_changing_source_admission() {
    let mut animation = animated_alpha();
    let mut published = Vec::new();
    assert!(!sample_and_publish_material(
        &mut animation,
        10.,
        frame(10.),
        true,
        true,
        |sample| published.push(sample.alpha)
    ));
    assert!(
        sample_and_publish_material(&mut animation, 10.5, frame(10.5), true, true, |sample| {
            published.push(sample.alpha)
        }),
        "alpha zero is never persisted as source PVS admission"
    );
    assert_eq!(published, [0., 0.5]);
}
