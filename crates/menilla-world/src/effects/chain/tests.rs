use super::*;
use std::collections::BTreeMap;

#[test]
fn source_ribbon_has_jittered_interior_pinned_ends_and_unmodified_white_texture_tint() {
    let mut points = Vec::new();
    subdivide(
        Vec3::ZERO,
        Vec3::X * 30.,
        &binding(false).effect,
        &mut 5,
        &mut points,
    );
    assert_eq!(points.len(), 13);
    assert_eq!(points[0], Vec3::ZERO);
    assert_eq!(points[12], Vec3::X * 30.);
    assert!(points[1..12].iter().any(|p| p.y.abs() > 0.01));
    for (i, p) in points.iter().enumerate() {
        let offset = *p - Vec3::X * (30. * i as f32 / 12.);
        assert!(offset.abs().max_element() <= 30. * 0.04 + 1e-5);
    }
    let mut batch = FxBatch::default();
    push_strand(&mut batch, &points, 0.5, -0.2, Vec3::NEG_Z);
    assert_eq!(batch.vertices.len(), 48);
    assert_eq!(batch.indices.len(), 72);
    assert!(batch.vertices.iter().all(|v| v.color == [1.; 4]));
    assert_eq!(batch.vertices[0].position, Vec3::ZERO.to_array());
    assert_eq!(batch.vertices[0].uv, [-0.2, 0.5]);
    assert_eq!(batch.vertices[46].position, (Vec3::X * 30.).to_array());
    assert_eq!(batch.vertices[46].uv, [0.8, 0.5]);
}

#[test]
fn source_advection_preserves_endpoints_and_exact_three_quarter_history() {
    let mut points = vec![Vec3::ZERO, Vec3::Y, Vec3::X];
    let fresh = [Vec3::X, Vec3::Z, Vec3::Y];
    advect(&mut points, &fresh);
    assert_eq!(
        points,
        vec![Vec3::X, Vec3::Y * 0.75 + Vec3::Z * 0.25, Vec3::Y]
    );
    advect(&mut points, &[Vec3::ZERO, Vec3::X]);
    assert_eq!(points, vec![Vec3::ZERO, Vec3::X]);
}

#[test]
fn source_scroll_sign_and_spindle_width_survive_myth_batch_conversion() {
    assert_eq!(advance_scroll(0., 0.25, 1.), (0.25, -0.25));
    assert_eq!(advance_scroll(0., 0.25, -0.5), (0.25, 0.5));
    assert_eq!(advance_scroll(5., 3., 0.), (0., 0.));
    let mut batch = FxBatch::default();
    push_strand(
        &mut batch,
        &[Vec3::ZERO, Vec3::X, Vec3::X * 2.],
        0.5,
        0.,
        Vec3::NEG_Z,
    );
    assert_eq!(
        Vec3::from(batch.vertices[2].position).distance(Vec3::from(batch.vertices[1].position)),
        1.
    );
    assert_eq!(batch.vertices[0].position, batch.vertices[3].position);
    assert_eq!(batch.vertices[5].position, batch.vertices[6].position);
    let mut along_camera = FxBatch::default();
    push_strand(
        &mut along_camera,
        &[Vec3::ZERO, Vec3::NEG_Z, Vec3::NEG_Z * 2.],
        0.5,
        0.,
        Vec3::NEG_Z,
    );
    assert!(
        along_camera
            .vertices
            .iter()
            .all(|v| Vec3::from(v.position).is_finite())
    );
    assert_eq!(
        along_camera.vertices[1].position,
        along_camera.vertices[2].position
    );
}

fn binding(persistent: bool) -> ChainBinding {
    ChainBinding {
        effect: ChainEffect {
            avg_seg_len: 2.78,
            half_width: 0.5,
            noise_scale: 0.04,
            scroll_period_s: 1.,
            bolt_life_ms: 1000,
            bolt_stagger_ms: 300,
            texture: "Textures\\SpellChainEffects\\Lightning.blp".into(),
        },
        proc: ChainProc {
            effect_id: 1,
            beams: 1,
            flag: persistent,
            ty: 12,
        },
        texture: 7,
        dest_tag: Some(34),
    }
}
fn play(runtime: &mut ChainRuntime<u64>, persistent: bool, targets: Vec<u64>) {
    runtime.play(ChainPlay {
        spell_id: 421,
        caster: 0,
        targets,
        binding: binding(persistent),
        seed: 0x9E37_79B9 ^ 421u32.wrapping_mul(2654435761),
    });
}
fn positions() -> BTreeMap<u64, Vec3> {
    BTreeMap::from([
        (0, Vec3::Y),
        (1, Vec3::X * 5.),
        (2, Vec3::X * 10.),
        (3, Vec3::X * 15.),
    ])
}
fn sample(runtime: &mut ChainRuntime<u64>, positions: &BTreeMap<u64, Vec3>) {
    runtime.sample_endpoints(&|key, _| positions.get(&key).copied());
}

#[test]
fn timed_chain_uses_dbc_stagger_tracks_live_units_and_freezes_when_parked() {
    let mut runtime = ChainRuntime::default();
    let mut positions = positions();
    play(&mut runtime, false, vec![1, 2, 3]);
    sample(&mut runtime, &positions);
    let frame = runtime.frame(Vec3::new(0., 5., 10.), Vec3::ZERO);
    assert_eq!(frame.batches.len(), 1);
    assert_eq!(frame.batches[0].texture, 7);
    assert_eq!(frame.batches[0].blend, FxBlend::Add);
    assert!(frame.batches[0].wrap_u && frame.batches[0].two_sided);
    assert!(!frame.batches[0].depth_write);
    assert!(frame.batches[0].lighting.is_none());
    assert!(runtime.beams[0].bolts[1].strands[0].is_empty());
    for _ in 0..3 {
        runtime.advance(0.1);
    }
    runtime.advance(0.01);
    sample(&mut runtime, &positions);
    runtime.frame(Vec3::new(0., 5., 10.), Vec3::ZERO);
    assert!(!runtime.beams[0].bolts[1].strands[0].is_empty());
    assert!(runtime.beams[0].bolts[2].strands[0].is_empty());
    positions.insert(1, Vec3::new(6., 0., 1.));
    runtime.advance(0.);
    sample(&mut runtime, &positions);
    runtime.frame(Vec3::new(0., 5., 10.), Vec3::ZERO);
    let frozen = runtime.beams[0].bolts[0].strands[0].clone();
    assert_eq!(frozen.last().copied(), Some(Vec3::new(6., 0., 1.)));
    runtime.frame(Vec3::new(0., 5., 10.), Vec3::ZERO);
    assert_eq!(runtime.beams[0].bolts[0].strands[0], frozen);
}

#[test]
fn missing_endpoint_hides_adjacent_hops_without_retargeting_and_returned_body_resolves() {
    let mut runtime = ChainRuntime::default();
    let mut positions = positions();
    play(&mut runtime, false, vec![1, 2, 3]);
    for _ in 0..7 {
        runtime.advance(0.1);
    }
    positions.remove(&1);
    sample(&mut runtime, &positions);
    runtime.frame(Vec3::Z * 10., Vec3::ZERO);
    assert!(runtime.beams[0].bolts[0].strands[0].is_empty());
    assert!(runtime.beams[0].bolts[1].strands[0].is_empty());
    assert!(!runtime.beams[0].bolts[2].strands[0].is_empty());
    positions.insert(1, Vec3::X * 5.);
    sample(&mut runtime, &positions);
    runtime.frame(Vec3::Z * 10., Vec3::ZERO);
    assert!(!runtime.beams[0].bolts[0].strands[0].is_empty());
    assert!(!runtime.beams[0].bolts[1].strands[0].is_empty());
    positions.remove(&0);
    sample(&mut runtime, &positions);
    assert!(runtime.is_empty());
}

#[test]
fn persistent_flag_bypasses_hop_windows_and_expiry_until_real_reap_or_caster_loss() {
    let mut runtime = ChainRuntime::default();
    let positions = positions();
    play(&mut runtime, true, vec![1, 2, 3]);
    sample(&mut runtime, &positions);
    runtime.frame(Vec3::Z * 10., Vec3::ZERO);
    assert!(
        runtime.beams[0]
            .bolts
            .iter()
            .all(|bolt| !bolt.strands[0].is_empty())
    );
    for _ in 0..40 {
        runtime.advance(0.1);
    }
    sample(&mut runtime, &positions);
    assert_eq!(runtime.len(), 1, "flagged beam has no time-based expiry");
    play(&mut runtime, true, vec![2]);
    assert_eq!(
        runtime.len(),
        1,
        "the same caster/spell persistent slot is replaced"
    );
    runtime.retain_channels(|caster, spell, target| caster == 0 && spell == 421 && target == 2);
    assert_eq!(runtime.len(), 1);
    runtime.stop(0, 421);
    assert!(runtime.is_empty());
    play(&mut runtime, false, vec![1]);
    runtime.stop(0, 421);
    assert_eq!(
        runtime.len(),
        1,
        "Hold reap cannot destroy a timed cast beam"
    );
}
