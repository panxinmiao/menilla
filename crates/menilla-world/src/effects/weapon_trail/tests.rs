//! The swing arithmetic, pinned against `0x6c6560`'s own numbers.

use super::*;

/// A shipped proc, kit 324: `#f82929`, alpha 100, 600 ms.
fn kit_324() -> TrailProc {
    TrailProc {
        packed: 0x64f8_2929,
        duration_ms: 600,
    }
}

fn armed(trail: TrailProc) -> WeaponTrail {
    let mut t = WeaponTrail::new(Vec3::Y, Vec3::ZERO);
    t.arm(trail, 0);
    t
}

/// `0x6c6560` with the shipped `CharParamThree = 100` and a 16.7 ms frame: `fadeStep = 5`, so
/// `nSegments = 20`, about 0.33 s of trail history.
#[test]
fn shipped_frame_gives_five_and_twenty() {
    for dt in [16, 17] {
        assert_eq!(fade_step(dt, 100), 5, "dt {dt} ms at alpha 100");
    }
    assert_eq!(100 / fade_step(16, 100), 20);
}

/// The floor is `cmp al,1`, a low-byte test, so exactly 256 takes the floor and a long hitch does
/// not end the trail.
#[test]
fn fade_step_floor_is_the_low_byte() {
    assert_eq!(fade_step(0, 100), 1, "a zero delta floors");
    assert_eq!(fade_step(1, 100), 1, "trunc(0.33) = 0 floors");
    assert_eq!(
        fade_step(768, 100),
        1,
        "trunc = 256, low byte 0 -> the floor"
    );
    assert_eq!(fade_step(771, 100), 257, "trunc = 257, low byte 1 -> kept");
}

/// The writer masks `& 127` and the reader divides `% 127`. Below the capacity they agree
/// exactly; past it the reader is off by one counter, which swaps the ribbon's two edges.
#[test]
fn ring_read_and_write_diverge_past_127() {
    let mut t = armed(kit_324());
    let s = t.swing.as_mut().expect("armed");
    for i in 0..127u32 {
        s.push(Vec3::splat(i as f32));
    }
    for i in 0..127u32 {
        assert_eq!(s.read(i), Vec3::splat(i as f32), "counter {i} is exact");
    }
    // Counter 128 writes slot 0, but the reader's `128 % 127 = 1` picks slot 1, the sample
    // counter 129 writes, one ahead.
    for i in 127..135u32 {
        s.push(Vec3::splat(i as f32));
    }
    assert_eq!(
        s.read(128),
        Vec3::splat(129.0),
        "the reader lands one counter late — the shipped 5875 mismatch, not a slip"
    );
}

/// The ring never reports more than its capacity, and the floor follows the head.
#[test]
fn push_bounds_the_ring_at_capacity() {
    let mut t = armed(kit_324());
    let s = t.swing.as_mut().expect("armed");
    for i in 0..300u32 {
        s.push(Vec3::splat(i as f32));
        assert!(s.head - s.tail <= RING_SLOTS, "at push {i}");
    }
    assert_eq!(s.head - s.tail, RING_SLOTS);
}

/// Re-arming a live swing resets its ring in place (`0x6c675f`) rather than stacking a second
/// trail.
#[test]
fn rearm_resets_rather_than_stacks() {
    let mut t = armed(kit_324());
    let s = t.swing.as_mut().expect("armed");
    for i in 0..40u32 {
        s.push(Vec3::splat(i as f32));
    }
    assert_eq!(s.head, 40);
    t.arm(kit_324(), 5_000);
    let s = t.swing.as_ref().expect("still armed");
    assert_eq!((s.head, s.tail), (0, 0), "the ring restarts");
    assert_eq!(s.start_ms, 5_000, "and so does the clock");
}

/// One whole swing at 60 Hz, kit 324: how long it lives, how long it gets, and that it dies.
#[test]
fn kit_324_at_sixty_hz() {
    let mut t = armed(kit_324());
    let (mut frame, mut longest, mut appended) = (0u32, 0usize, 0u32);
    let end = loop {
        frame += 1;
        let now = frame * 1000 / 60;
        let blade = Vec3::new(frame as f32 * 0.1, 0.0, 0.0);
        let swing = t.swing.as_mut().expect("live");
        let before = swing.head;
        match swing.step(now, blade, blade + Vec3::Y) {
            Step::Ended => break now,
            Step::Strip(s) => {
                longest = longest.max(s.len());
                appended += (swing.head - before) / 2;
            }
        }
        assert!(frame < 10_000, "the trail must terminate");
    };
    assert_eq!(appended, 35, "appends for the 600 ms duration at 60 Hz");
    // Nominal 20 pairs, but `fadeStep` truncates, so as the alpha decays the quotient rises:
    // alpha 68 at 16 ms gives step 3 and 22 pairs. The ring's 64 pairs is the ceiling.
    assert_eq!(
        longest, 22,
        "the retained history peaks just over the nominal 20 pairs"
    );
    // `fadeStep = trunc(dt·alpha/300)` shrinks with the alpha it decays (alpha 54 gives 2, not
    // 2.88), so the decay is sub-exponential and a 600 ms kit is on screen for about twice that.
    assert_eq!(
        end, 1_250,
        "a 600 ms kit is visible for 1.25 s, not the constant-step ~0.6 s"
    );
}

/// The oldest retained pair is the opaque end, the pair at the weapon the transparent one; once the
/// ring holds its full `2·segments` the ramp reaches exactly 0 there.
#[test]
fn the_far_end_of_the_arc_is_the_opaque_end() {
    let mut t = armed(kit_324());
    let swing = t.swing.as_mut().expect("live");
    let mut strip = Vec::new();
    // Twenty appended frames first fill the `alpha/fadeStep` segments.
    for frame in 1..=20u32 {
        let blade = Vec3::new(frame as f32, 0.0, 0.0);
        match swing.step(frame * 1000 / 60, blade, blade + Vec3::Y) {
            Step::Strip(s) => strip = s,
            Step::Ended => panic!("still within the duration"),
        }
    }
    let alphas: Vec<f32> = strip.iter().map(|&(_, _, a)| a).collect();
    assert!(alphas.len() > 2);
    assert!(
        alphas.windows(2).all(|w| w[0] > w[1]),
        "alpha must fall from the oldest sample to the weapon: {alphas:?}"
    );
    // One `fadeStep` per pair, subtracted before the pair is stored, so the last term is zero.
    let drop = alphas[0] - alphas[1];
    assert!(
        alphas.windows(2).all(|w| (w[0] - w[1] - drop).abs() < 1e-6),
        "a constant fadeStep per pair: {alphas:?}"
    );
    assert_eq!(
        alphas[alphas.len() - 1],
        0.0,
        "the end at the blade is transparent: {alphas:?}"
    );
    assert!(
        alphas[0] > 0.3,
        "and the far end is the opaque one: {alphas:?}"
    );
}

/// Before the ring fills, the oldest pair carries `alpha − fadeStep`: 95/255 at alpha 100.
#[test]
fn the_oldest_pair_carries_alpha_minus_one_step() {
    let mut t = armed(kit_324());
    let swing = t.swing.as_mut().expect("live");
    let mut strip = Vec::new();
    for frame in 1..=10u32 {
        match swing.step(frame * 1000 / 60, Vec3::ZERO, Vec3::Y) {
            Step::Strip(s) => strip = s,
            Step::Ended => panic!("still within the duration"),
        }
    }
    assert_eq!(swing.alpha, 100, "still inside the first half");
    assert!((strip[0].2 - 95.0 / 255.0).abs() < 1e-6, "{}", strip[0].2);
}

/// A trail holds full strength for its first half; the decay only starts past `duration/2`.
#[test]
fn alpha_holds_until_the_half_duration_mark() {
    let mut t = armed(kit_324());
    let swing = t.swing.as_mut().expect("live");
    for frame in 1..=22u32 {
        let now = frame * 1000 / 60;
        assert!(matches!(
            swing.step(now, Vec3::ZERO, Vec3::Y),
            Step::Strip(_)
        ));
        if now <= 300 {
            assert_eq!(swing.alpha, 100, "still at full strength at {now} ms");
        }
    }
    assert!(swing.alpha < 100, "and decaying past the mark");
}

/// Whirlwind's 10 000 ms spin is the one shipped kit that outruns the ring and shows the
/// reader/writer modulus mismatch.
#[test]
fn only_whirlwind_outruns_the_ring() {
    let whirlwind = TrailProc {
        packed: 0x64f7_1717,
        duration_ms: 10_000,
    };
    for (trail, outruns) in [(kit_324(), false), (whirlwind, true)] {
        let mut t = armed(trail);
        let mut frame = 0u32;
        let head = loop {
            frame += 1;
            let swing = t.swing.as_mut().expect("live");
            if matches!(
                swing.step(frame * 1000 / 60, Vec3::ZERO, Vec3::Y),
                Step::Ended
            ) {
                break swing.head;
            }
            assert!(frame < 10_000);
        };
        assert_eq!(
            head > READ_MODULUS,
            outruns,
            "{} ms appended {head} samples",
            trail.duration_ms
        );
    }
}

fn owner(serial: u64, visible: bool, x: f32) -> UnitFrame<u64> {
    let mut scene = myth::prelude::Scene::new();
    let root = scene.add_node(myth::prelude::Node::new());
    UnitFrame {
        owner: 9,
        animation_start_serial: serial,
        visible,
        ambient: [0.5, 0.25, 1.],
        props: (0..2)
            .map(|hand| EquippedProp {
                root,
                display: 100 + hand as u32,
                index: hand,
                hand,
                bottom: Vec3::new(x, 0., hand as f32),
                top: Vec3::new(x, 1., hand as f32),
            })
            .collect(),
    }
}

/// Source lifetime and rendering seam: no synthetic start clock, both real
/// hands, hidden ageing, and actual Fx geometry rather than a decoded-proc count.
#[test]
fn real_animation_edge_fires_both_blades_once_into_the_effect_stream() {
    let mut runtime = WeaponTrailRuntime::default();
    let eye = Vec3::new(0., 0., 10.);
    let target = Vec3::ZERO;
    runtime.after_animation(0, [owner(0, true, 0.)], eye, target);
    runtime.arm(9, kit_324());
    assert!(runtime
        .after_animation(16, [owner(0, true, 0.2)], eye, target)
        .batches
        .is_empty());
    assert_eq!(runtime.stats()["pending"], 1);
    // The second type8 write replaces the same pending unit word.
    runtime.arm(
        9,
        TrailProc {
            packed: 0x64ff_8040,
            duration_ms: 600,
        },
    );
    runtime.after_animation(32, [owner(1, true, 0.4)], eye, target);
    let frame = runtime.after_animation(48, [owner(1, true, 0.6)], eye, target);
    assert_eq!(frame.batches.len(), 2);
    assert_eq!(
        (
            runtime.stats()["fires"].as_u64(),
            runtime.stats()["armed_hands"].as_u64()
        ),
        (Some(1), Some(2))
    );
    let batch = &frame.batches[0];
    assert_eq!(
        (
            batch.texture,
            batch.blend,
            batch.depth_test,
            batch.depth_write,
            batch.two_sided
        ),
        (0, FxBlend::Alpha, false, false, true)
    );
    assert!(batch.lighting.is_none());
    assert_eq!(batch.indices, [0, 1, 2, 0, 2, 3]);
    assert_eq!(batch.vertices[0].position, [0.4, 0., 0.]);
    assert_eq!(batch.vertices[1].position, [0.6, 0., 0.]);
    assert_eq!(
        batch.vertices[0].color[..3],
        [0.5, 128. / 255. * 0.25, 64. / 255.]
    );
    assert!(batch.vertices[0].color[3] > batch.vertices[1].color[3]);
    assert!(runtime
        .after_animation(64, [owner(1, false, 1.)], eye, target)
        .batches
        .is_empty());
    assert_eq!(runtime.stats()["live_hands"], 2, "hidden is not destroyed");
    assert_eq!(
        runtime
            .after_animation(80, [owner(1, true, 1.2)], eye, target)
            .batches
            .len(),
        2
    );
    let mut scene = myth::prelude::Scene::new();
    scene.add_node(myth::prelude::Node::new());
    let new_root = scene.add_node(myth::prelude::Node::new());
    let mut replaced = owner(1, true, 1.4);
    for prop in &mut replaced.props {
        prop.root = new_root;
    }
    assert!(runtime
        .after_animation(96, [replaced], eye, target)
        .batches
        .is_empty());
    assert_eq!(
        runtime.stats()["live_hands"],
        0,
        "new appearance cannot inherit old weapon rings"
    );
    // A despawn removes its pending word and rings, unlike hiding its blade.
    runtime.arm(9, kit_324());
    runtime.after_animation(916, [], eye, target);
    assert_eq!(runtime.stats()["units"], 0);
    assert_eq!(runtime.stats()["live_hands"], 0);
}

#[test]
fn display_rebuild_preserves_only_an_unfired_latch_for_the_new_drivers_next_pass() {
    let eye = Vec3::new(0., 0., 10.);
    for old_started in [false, true] {
        let mut runtime = WeaponTrailRuntime::default();
        runtime.after_animation(0, [owner(3, true, 0.)], eye, Vec3::ZERO);
        runtime.arm(9, kit_324());
        runtime.before_body_rebuild(9, Some(if old_started { 4 } else { 3 }));
        runtime.body_rebuilt(9);
        runtime.after_animation(16, [owner(1, true, 1.)], eye, Vec3::ZERO);
        assert_eq!(
            runtime.stats()["pending"],
            if old_started { 0 } else { 1 },
            "only an actually accepted old-driver start consumes the latch"
        );
        assert_eq!(
            runtime.stats()["live_hands"],
            0,
            "old blade rings died and newborn start is next frame"
        );
        runtime.after_animation(32, [owner(1, true, 1.2)], eye, Vec3::ZERO);
        let output = runtime.after_animation(48, [owner(1, true, 1.4)], eye, Vec3::ZERO);
        assert_eq!(output.batches.len(), if old_started { 0 } else { 2 });
        assert_eq!(runtime.stats()["pending"], 0);
    }
}
