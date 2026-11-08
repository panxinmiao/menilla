//! Original aura notify → actual display swap → next-frame authored morph FX.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use crate::client::tests::Harness;
use menilla_world::effects::client::Owner;

/// Compose the actual world HDR/gamma passes and FrameXML hook without running
/// a client pump, Engine update, actor driver, FX simulation or source clock.
fn compose_control(client: &mut Client, engine: &mut Engine) -> Vec<u8> {
    assert!(!client.cover.active);
    let world = client.world.as_mut().unwrap();
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.prepare_render(engine);
    let (composer, gamma) = world.compose(engine).unwrap();
    composer
        .add_custom_pass(HookStage::AfterPostProcess, move |graph, bb| {
            ui.wire(graph, bb, gamma.get())
        })
        .render();
    engine.renderer.readback_pixels().unwrap()
}

/// Republish the existing world-owned model pools, then this binding's client
/// heap, at dt=0. prepare_render replaces the prior combined draw heap before
/// append, so repeated controls neither accumulate spell groups nor remove
/// the independently owned terrain/doodad/body model effects.
fn publish_control(client: &mut Client, engine: &mut Engine) {
    let world = client.world.as_mut().unwrap();
    world.begin_client_spell_frame();
    world.prepare_render(engine).unwrap();
    client
        .spell_fx
        .frame(
            engine,
            world,
            &client.session,
            0.,
            client.virtual_elapsed.as_secs_f64(),
        )
        .unwrap();
    world.finish_client_spell_frame();
    // Normal step already drained its messages. This dt=0 publication has no
    // new animation/marker edge; do not leak its ModelOwners snapshot forward.
    let _ = client.spell_fx.take_consequences();
}

fn changed_pixels(
    a: &[u8],
    b: &[u8],
    size: (u32, u32),
    threshold: u8,
) -> (usize, Option<[u32; 4]>) {
    assert_eq!(a.len(), b.len());
    let mut count = 0;
    let mut bounds = [size.0, size.1, 0, 0];
    for (i, (a, b)) in a.chunks_exact(4).zip(b.chunks_exact(4)).enumerate() {
        if a[..3]
            .iter()
            .zip(&b[..3])
            .any(|(a, b)| a.abs_diff(*b) > threshold)
        {
            count += 1;
            let x = i as u32 % size.0;
            let y = i as u32 / size.0;
            bounds[0] = bounds[0].min(x);
            bounds[1] = bounds[1].min(y);
            bounds[2] = bounds[2].max(x + 1);
            bounds[3] = bounds[3].max(y + 1);
        }
    }
    (count, (count != 0).then_some(bounds))
}

pub(super) fn verify(
    client: &mut Client,
    engine: &mut Engine,
    harness: &Harness,
    elapsed: &mut Duration,
) {
    let male = client.session.catalogs.create.body_display(1, 0).unwrap();
    let female = client.session.catalogs.create.body_display(1, 1).unwrap();
    let allocation = client.session.objects().object(0x42).unwrap().allocation;
    let owner = Owner {
        guid: 0x42,
        allocation,
    };
    let impact = client.session.spell_fx_definition(118, None).unwrap();
    assert!(
        impact
            .kit(menilla_assets::spell_visual::SpellVisualStage::Impact)
            .is_some_and(|kit| !kit.effects.is_empty()),
        "real installed Polymorph authored impact"
    );
    let update = |pairs: &[(u16, u32)]| {
        harness
            .events
            .send(SessionEvent::ObjectValues {
                guid: 0x42,
                fields: benilla_protocol::ObjectFields::from_pairs(pairs),
            })
            .unwrap();
        harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    };
    // This fixture measures adjacent logical swap/morph receipts with cached
    // bodies. Prime those exact canonical appearances through the ordinary
    // native path first; cold preparation is covered by the stream fixture.
    let clock = client.virtual_elapsed;
    let real_clock = *elapsed;
    for (bytes0, display) in [(0x010101, female), (0x0101, male)] {
        update(&[(36, bytes0), (131, display)]);
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            assert!(
                Instant::now() < deadline,
                "morph appearance did not become ready: {}",
                client.audit()
            );
            step_with_clocks(client, engine, elapsed, Duration::ZERO, 0.);
            if client
                .world
                .as_ref()
                .unwrap()
                .client_actor_root(0x42)
                .is_some()
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    // Drain the unmeasured restore's next-frame receipt before arming 118.
    step_with_clocks(client, engine, elapsed, Duration::ZERO, 0.);
    assert_eq!(client.virtual_elapsed, clock);
    assert_eq!(*elapsed, real_clock);
    let original = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_root(0x42)
        .unwrap();
    let consumed = |client: &Client| {
        client.spell_fx.diagnostics()["morph"]["consumed"]
            .as_u64()
            .unwrap()
    };
    let before = consumed(client);
    update(&[(36, 0x010101), (47, 118), (131, female)]);
    step(client, engine, elapsed);
    let shifted = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_root(0x42)
        .unwrap();
    assert_ne!(shifted, original);
    assert_eq!(
        consumed(client),
        before,
        "the actual swap belongs to next frame's replay"
    );
    assert!(!client.spell_fx.morph_drawn(owner, 118));
    // On the immediately following frame, removal re-arms the same form, then
    // the previous swap consumes it before this frame tears down its driver.
    update(&[(36, 0x0101), (47, 0), (131, male)]);
    step(client, engine, elapsed);
    let restored = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_root(0x42)
        .unwrap();
    assert_ne!(restored, shifted);
    assert_eq!(consumed(client), before + 1);
    assert_eq!(
        client
            .world
            .as_ref()
            .unwrap()
            .client_actor_animation_diagnostics(0x42)
            .unwrap()["source_age_seconds"],
        0.,
        "a current swap resets the actual pre-visuals driver rather than replaying on the new driver"
    );
    let mut drawn = client.spell_fx.morph_drawn(owner, 118);
    for _ in 0..120 {
        if drawn {
            break;
        }
        step(client, engine, elapsed);
        drawn = client.spell_fx.morph_drawn(owner, 118);
    }
    assert!(
        drawn,
        "the real next-frame receipt must draw its authored impact through the native room route"
    );
    assert_eq!(
        consumed(client),
        before + 1,
        "current swap cannot replay an already consumed latch again"
    );
    assert_eq!(
        client.world.as_ref().unwrap().client_actor_root(0x42),
        Some(restored)
    );

    // First draw can contain only a few newborn particles. Use a fixed half
    // second of normal 30 Hz source steps after actual authored attachment;
    // neither the camera nor the resource's emission/size/opacity is altered.
    let first_draw_time = client.virtual_elapsed;
    for _ in 0..15 {
        step(client, engine, elapsed);
    }
    assert!(((client.virtual_elapsed - first_draw_time).as_secs_f64() - 0.5).abs() < 1e-6);
    assert!(client.spell_fx.morph_drawn(owner, 118));
    assert_eq!(consumed(client), before + 1);
    assert_eq!(
        client.world.as_ref().unwrap().client_actor_root(0x42),
        Some(restored)
    );
    let time = client.virtual_elapsed;
    let frames = client.frames;
    let source_frame = *elapsed;
    let ui_frame = client.session.ui_frame();
    let camera = client.world.as_ref().unwrap().camera_pose();
    let actor = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_animation_diagnostics(0x42)
        .unwrap();
    let world_before = client.world.as_ref().unwrap().audit(engine);
    let fx_on = client.spell_fx.diagnostics();
    let binding_count = impact
        .kit(menilla_assets::spell_visual::SpellVisualStage::Impact)
        .unwrap()
        .effects
        .len();
    assert_eq!(
        fx_on["runtime"]["instances"].as_u64(),
        Some(binding_count as u64),
        "the isolated spell heap must contain only the real morph impact bindings"
    );
    let with_fx = compose_control(client, engine);

    // Temporarily park the single actual binding, retaining its authored pools
    // for ON-repeat. The empty binding uses the same canonical unit/room/camera
    // queries, but contributes no spell groups. No model-owned FX are cleared.
    let original = std::mem::take(&mut client.spell_fx);
    publish_control(client, engine);
    let fx_off = client.spell_fx.diagnostics();
    assert_eq!(fx_off["runtime"]["instances"], 0);
    assert_eq!(fx_off["runtime"]["draw_groups"], 0);
    let without_fx = compose_control(client, engine);
    publish_control(client, engine);
    let without_fx_again = compose_control(client, engine);
    let world_off = client.world.as_ref().unwrap().audit(engine);
    let control = std::mem::replace(&mut client.spell_fx, original);
    drop(control);
    publish_control(client, engine);
    let with_fx_again = compose_control(client, engine);
    let world_after = client.world.as_ref().unwrap().audit(engine);
    assert_eq!(client.virtual_elapsed, time);
    assert_eq!(client.frames, frames);
    assert_eq!(*elapsed, source_frame);
    assert_eq!(client.session.ui_frame().at, ui_frame.at);
    assert_eq!(client.session.ui_frame().elapsed, ui_frame.elapsed);
    assert_eq!(client.world.as_ref().unwrap().camera_pose(), camera);
    assert_eq!(consumed(client), before + 1);
    assert_eq!(
        client.spell_fx.diagnostics()["runtime"]["particle_births"],
        fx_on["runtime"]["particle_births"]
    );
    assert_eq!(
        client.world.as_ref().unwrap().client_actor_root(0x42),
        Some(restored)
    );
    assert_eq!(
        client
            .world
            .as_ref()
            .unwrap()
            .client_actor_animation_diagnostics(0x42)
            .unwrap(),
        actor
    );
    assert_eq!(
        world_before["source_seconds"],
        world_after["source_seconds"]
    );
    assert_eq!(
        world_before["environment_seconds"],
        world_after["environment_seconds"]
    );
    for key in [
        "hosts",
        "models",
        "live_particles",
        "ribbon_edges",
        "births",
        "emission_deferred",
    ] {
        assert_eq!(
            world_before["effects"][key], world_off["effects"][key],
            "world-model FX {key} must survive the spell-only control"
        );
        assert_eq!(world_before["effects"][key], world_after["effects"][key]);
    }
    let size = engine.size();
    let (changed, bounds) = changed_pixels(&with_fx, &without_fx, size, 8);
    let (changed_again, bounds_again) = changed_pixels(&with_fx_again, &without_fx_again, size, 8);
    let (on_noise, _) = changed_pixels(&with_fx, &with_fx_again, size, 0);
    let (off_noise, _) = changed_pixels(&without_fx, &without_fx_again, size, 0);
    assert_eq!(
        (on_noise, off_noise),
        (0, 0),
        "same-clock controls must not introduce unrelated visible changes"
    );
    assert!(
        changed > 24 && changed_again > 24,
        "real native Polymorph must contribute GPU pixels, beyond a draw serial: {changed}/{changed_again}; fx={fx_on}"
    );
    assert_eq!(bounds, bounds_again);
    capture(client, engine, "morph-replay");
    if let Some(folder) = std::env::var_os("MENILLA_NATIVE_EVIDENCE") {
        let folder = PathBuf::from(folder);
        let path = folder.join("menilla-native-morph-replay-pixels.json");
        super::super::super::worldview::guard_output_path(&path, &client.data).unwrap();
        for (name, pixels) in [
            ("morph-replay-first", &with_fx),
            ("morph-replay-control", &without_fx),
            ("morph-replay-control-repeat", &without_fx_again),
        ] {
            image::save_buffer(
                folder.join(format!("menilla-native-{name}.png")),
                pixels,
                size.0,
                size.1,
                image::ColorType::Rgba8,
            )
            .unwrap();
        }
        std::fs::write(path, serde_json::to_vec_pretty(&serde_json::json!({
            "scope":"actual native aura118/removal, true display rebuild and next-frame morph replay; installed M2/BLP through original room/HDR/gamma/UI composition; channels-only transport",
            "source_sample":"15 normal 30Hz ticks after the first authored draw; no camera/resource edits",
            "first_draw_virtual_seconds":first_draw_time.as_secs_f64(), "sample_virtual_seconds":time.as_secs_f64(),
            "same_clock":true,"on_repeat_changed_pixels":on_noise,"off_repeat_changed_pixels":off_noise,
            "repeat_rgb_difference_threshold":0,
            "changed_pixels":changed,"changed_pixels_repeat":changed_again,"changed_bounds":bounds,
            "rgb_difference_threshold":8,"body_root_stable":true,"actor_driver_stable":true,"world_model_fx_preserved":true,
            "definition":impact,"fx_on":fx_on,"fx_off":fx_off,
            "world_effects_on":world_before["effects"],"world_effects_off":world_off["effects"],"world_effects_restored":world_after["effects"]
        })).unwrap()).unwrap();
    }
    // Retire this one-shot before the remaining movement/worldport fixture.
    for _ in 0..90 {
        step(client, engine, elapsed);
    }
}
