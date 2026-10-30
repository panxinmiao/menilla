//! Consumer of independently executed pinned particle source. Registered under `recursive`.
//! The fixture generator does not link this crate or any Myth simulation code.
use super::*;

fn fixture() -> Value {
    serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/recursive_particles/reference.json"
    )))
    .unwrap()
}

fn number(v: &Value) -> f32 {
    v.as_f64().unwrap() as f32
}

fn array3(v: &Value) -> [f32; 3] {
    std::array::from_fn(|i| number(&v[i]))
}

fn def() -> ParticleEmitterDef {
    ParticleEmitterDef {
        flags: 0,
        position: [7., -11., 3.],
        bone: 0,
        shape: bf::ParticleShape::Plane,
        blend: bf::ParticleBlend::Alpha,
        lit: true,
        geometry_model: None,
        recursion_model: None,
        texture: Some("fixture.blp".into()),
        tile_rows: 1,
        tile_cols: 1,
        head_tail: 0,
        timing: bf::EmitTiming::constant(20.),
        params: bf::EmitParams::constant(bf::ParamsNow {
            lifespan: 2.,
            ..Default::default()
        }),
        drag: 0.,
        tail_time: 0.,
        angular_velocity_min: [0.; 3],
        angular_velocity_max: [0.; 3],
        inherit_scale: 0.,
        follow_speed1: 0.,
        follow_scale1: 0.,
        follow_speed2: 0.,
        follow_scale2: 0.,
        twinkle_speed: 0.,
        twinkle_percent: 1.,
        twinkle_min: 0.,
        twinkle_max: 0.,
        spline: bf::SplineData::new(vec![
            [0., 0., 0.],
            [1., 0., 0.5],
            [2., 1., 0.],
            [3., 1., 1.],
        ]),
        spin: 0.,
        over_life: bf::OverLife {
            mid: 0.5,
            color: [[1.; 4]; 3],
            scale: [0.2; 3],
            head_cells: [bf::CellRamp::new(0, 0); 2],
            tail_cells: [bf::CellRamp::new(0, 0); 2],
            repeat: [1.; 2],
        },
    }
}

fn emitter(source: ParticleEmitterDef, children: Vec<Definition>) -> Emitter {
    Emitter {
        source,
        children,
        texture: 0,
        geometry: None,
    }
}

fn parent(index: usize, frame: usize) -> Particle {
    let i = index as f32;
    let t = frame as f32;
    Particle {
        position: Vec3::new(10. + i + t * 0.25, 20. - i, 30. + i * 0.5),
        velocity: Vec3::new(1. + i, -0.5, i * 0.25),
        age: 0.,
        life: 10.,
        phase: 0,
        fresh: false,
        rotation: Quat::IDENTITY,
        angular_velocity: Vec3::ZERO,
    }
}

fn compare_float(actual: f32, expected_bits: &Value, label: &str) {
    let expected = f32::from_bits(expected_bits.as_u64().unwrap() as u32);
    // Upstream folds SRT+axis remap, Myth folds its prebuilt affine matrix. f32
    // association can differ, while counts, lifetime, RNG and phase must not.
    assert!(
        actual.is_finite() && (actual - expected).abs() <= 8e-6 + expected.abs() * 2e-6,
        "{label}: actual={actual}, source={expected}"
    );
}

#[test]
fn recursive_pools_match_independently_executed_pinned_source_over_323_frames() {
    let data = fixture();
    assert_eq!(
        data["upstream_commit"],
        "7a403d0506fc4958f9aedb1f358d8032e3720240"
    );
    let mut frames = 0;
    for case in data["cases"].as_array().unwrap() {
        let mut source = def();
        source.flags = case["parent_flags"].as_u64().unwrap() as u32;
        let mut child = def();
        child.flags = case["child_flags"].as_u64().unwrap() as u32;
        child.shape = match case["shape"].as_str().unwrap() {
            "Sphere" => bf::ParticleShape::Sphere,
            "Spline" => bf::ParticleShape::Spline,
            "Plane" => bf::ParticleShape::Plane,
            value => panic!("unknown fixture shape: {value}"),
        };
        child.drag = number(&case["drag"]);
        child.timing = bf::EmitTiming::constant(number(&case["rate"]));
        let p = &case["params"];
        child.params = bf::EmitParams::constant(bf::ParamsNow {
            emission_speed: number(&p["emission_speed"]),
            speed_variation: number(&p["speed_variation"]),
            vertical_range: number(&p["vertical_range"]),
            horizontal_range: number(&p["horizontal_range"]),
            gravity: number(&p["gravity"]),
            lifespan: number(&p["lifespan"]),
            area_length: number(&p["area_length"]),
            area_width: number(&p["area_width"]),
            z_source: number(&p["z_source"]),
        });
        let em = emitter(
            source,
            vec![Definition {
                source: child,
                texture: 0,
            }],
        );
        let mut pool = Pool::default();
        prepare(&mut pool, &em, case["seed"].as_u64().unwrap() as u32);
        let placement = Mat4::from_scale_rotation_translation(
            Vec3::from_array(array3(&case["scale"])),
            Quat::from_array(std::array::from_fn(|i| number(&case["rotation"][i]))),
            Vec3::new(100., 200., 300.),
        ) * pose::basis();
        let mut age = 0.;
        for (index, frame) in case["frames"].as_array().unwrap().iter().enumerate() {
            pool.particles = (0..frame["parents"].as_u64().unwrap() as usize)
                .map(|i| parent(i, index))
                .collect();
            let dt = number(&frame["dt"]);
            age += dt;
            let mut budget = 8192; // Existing independent fixture input budget.
            simulate(
                &em,
                &mut pool,
                placement,
                age,
                dt,
                frame["emitting"].as_bool().unwrap(),
                &mut budget,
                1.0,
            );
            let expected = &frame["expected"];
            let actual = &pool.children[0];
            let label = format!("{} frame {index}", case["name"]);
            assert_eq!(
                actual.rng,
                expected["rng"].as_u64().unwrap() as u32,
                "{label}"
            );
            assert_eq!(
                actual.pool.gate,
                expected["gate"].as_bool().unwrap(),
                "{label}"
            );
            assert_eq!(
                actual.pool.fraction.to_bits(),
                expected["fraction_bits"].as_u64().unwrap() as u32,
                "{label}"
            );
            let expected_particles = expected["particles"].as_array().unwrap();
            assert_eq!(
                actual.pool.particles.len(),
                expected_particles.len(),
                "{label}"
            );
            for (p, expected) in actual.pool.particles.iter().zip(expected_particles) {
                for i in 0..3 {
                    compare_float(p.position[i], &expected["position"][i], &label);
                    compare_float(p.velocity[i], &expected["velocity"][i], &label);
                }
                assert_eq!(
                    p.age.to_bits(),
                    expected["age"].as_u64().unwrap() as u32,
                    "{label}"
                );
                assert_eq!(
                    p.life.to_bits(),
                    expected["life"].as_u64().unwrap() as u32,
                    "{label}"
                );
                assert_eq!(
                    p.phase,
                    expected["phase"].as_u64().unwrap() as u32,
                    "{label}"
                );
                assert_eq!(p.fresh, expected["fresh"].as_bool().unwrap(), "{label}");
                assert_eq!(
                    p.rotation,
                    Quat::IDENTITY,
                    "children do not inherit geometry tumble"
                );
                assert_eq!(p.angular_velocity, Vec3::ZERO);
            }
            frames += 1;
        }
    }
    assert_eq!(frames, 323);
}

#[test]
fn recursive_prepare_retains_live_state_and_seeds_each_accepted_child_once() {
    let data = fixture();
    for case in data["filter_cases"].as_array().unwrap() {
        let accepted = case["expected"].as_array().unwrap();
        let inputs = case["rows"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let mut d = def();
                d.position[0] = index as f32;
                d.texture = row[0]
                    .as_bool()
                    .unwrap()
                    .then(|| format!("fixture-{index}.blp"));
                d.params = bf::EmitParams::constant(bf::ParamsNow {
                    lifespan: number(&row[1]),
                    ..Default::default()
                });
                d.timing = bf::EmitTiming::constant(number(&row[2]));
                d
            });
        let definitions: Vec<_> = accepted_sources(inputs)
            .map(|source| Definition {
                texture: source.position[0] as usize,
                source,
            })
            .collect();
        assert_eq!(
            definitions.iter().map(|d| d.texture).collect::<Vec<_>>(),
            accepted
                .iter()
                .map(|r| r[0].as_u64().unwrap() as usize)
                .collect::<Vec<_>>(),
            "{}: take(4) must precede filtering",
            case["name"]
        );
        let em = emitter(def(), definitions);
        let mut pool = Pool::default();
        prepare(&mut pool, &em, case["seed"].as_u64().unwrap() as u32);
        assert_eq!(pool.children.len(), accepted.len());
        for (actual, row) in pool.children.iter().zip(accepted) {
            assert_eq!(actual.rng, row[1].as_u64().unwrap() as u32);
        }
        if let Some(first) = pool.children.first_mut() {
            first.pool.fraction = 0.375;
            first.pool.particles.push(parent(0, 0));
            let rng = first.rng;
            prepare(&mut pool, &em, 99);
            assert_eq!(pool.children[0].rng, rng);
            assert_eq!(pool.children[0].pool.fraction, 0.375);
            assert_eq!(pool.children[0].pool.particles.len(), 1);
        }
    }
}

