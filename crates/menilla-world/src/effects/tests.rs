use super::kernel::{
    accumulate_emission, batch, depth_order, integrate_particle, Particle, ParticleStep,
};
use super::*;

fn live(position: Vec3, velocity: Vec3) -> Particle {
    Particle {
        position,
        velocity,
        age: 0.,
        life: 10.,
        phase: 0,
        fresh: true,
        rotation: Quat::IDENTITY,
        angular_velocity: Vec3::ZERO,
    }
}

#[test]
fn emission_burst_arms_on_the_scaled_gate_and_a_stop_clears_debt() {
    let (mut owed, mut gate) = (0., false);
    accumulate_emission(true, 7., true, 0.5, 0.2, &mut owed, &mut gate);
    assert_eq!(owed, 3.);
    owed -= 1.;
    accumulate_emission(true, 7., true, 0.5, 0.2, &mut owed, &mut gate);
    assert_eq!(
        owed, 2.,
        "a held burst keeps its pool debt; it does not fire again"
    );
    accumulate_emission(true, 7., false, 0.5, 0.2, &mut owed, &mut gate);
    assert_eq!((owed, gate), (0., false));
    accumulate_emission(false, 10., true, 0.25, 0.2, &mut owed, &mut gate);
    assert_eq!(
        owed, 0.5,
        "density and distance LOD multiply births, not size or lifetime"
    );
}

#[test]
fn sorted_cloud_uses_the_source_heap_tie_law() {
    assert_eq!(depth_order([1., 5., 3.].into_iter()), [1, 2, 0]);
    assert_eq!(depth_order([1.; 3].into_iter()), [2, 1, 0]);
    assert_eq!(depth_order([2., 1., 2., 2.].into_iter()), [3, 0, 2, 1]);
}

#[test]
fn integrate_uses_pre_gravity_displacement_and_skips_fresh_follow() {
    let mut particle = live(Vec3::ZERO, Vec3::X);
    let env = ParticleStep {
        dt: 0.5,
        gravity: Vec3::NEG_Y * 8.,
        drag: 1.,
        follow: Vec3::Z,
        kill_origin: None,
    };
    assert!(integrate_particle(&mut particle, &env));
    assert_eq!(particle.position, Vec3::new(0.5, -1., 0.));
    assert_eq!(particle.velocity, Vec3::new(0.5, -2., 0.));
    assert!(integrate_particle(&mut particle, &env));
    assert_eq!(particle.position.z, 1.);
    particle.age = 9.75;
    assert!(
        !integrate_particle(&mut particle, &env),
        "expiry precedes integration"
    );
}

#[test]
fn riding_reexpresses_only_the_frame_boundary_and_leaves_in_place() {
    let mut scene = Scene::new();
    let deck = scene.add_node(Node::new());
    let mut pool = Pool::default();
    let position = Vec3::new(-1286., 76., 189.);
    pool.particles.push(live(position, Vec3::X));
    let first =
        Mat4::from_rotation_translation(Quat::from_rotation_y(1.1), Vec3::new(-1280., 60., 185.));
    ride::retarget_pool(&mut pool, Some((deck, first)));
    assert!((pool.ride.to_world(pool.particles[0].position) - position).length() < 1e-3);
    let stored = pool.particles[0].position;
    let moved = Mat4::from_translation(Vec3::Y * 5.) * first;
    ride::retarget_pool(&mut pool, Some((deck, moved)));
    assert_eq!(
        pool.particles[0].position, stored,
        "same deck moves the draw, not the stored pool"
    );
    let expected = pool.ride.to_world(stored);
    ride::retarget_pool(&mut pool, None);
    assert!((pool.particles[0].position - expected).length() < 1e-3);
}

#[test]
fn committed_quad_light_clamps_only_rgb() {
    let mut batch = batch(0, FxBlend::Alpha);
    batch.vertices.push(FxVertex {
        position: [0.; 3],
        uv: [0.; 2],
        color: [0.8, 0.5, 0.2, 0.4],
    });
    lighting::quad_light(&mut batch, true, Some([2., 0.5, 0.]));
    assert_eq!(batch.vertices[0].color, [1., 0.25, 0., 0.4]);
    assert!(
        batch.lighting.is_none(),
        "a committed room node replaces scene sun lighting"
    );
}
