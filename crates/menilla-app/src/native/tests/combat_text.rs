//! Continue the installed native presentation fixture through real FCT ingress.
use super::*;
use crate::client::tests::Harness;
use menilla_world::presentation::combat_text::CombatText;

/// Redraw only the actual UI world-text band at the same camera/source time.
/// No client pump, actor/FX driver, Engine::update or artificial glyph is run.
fn compose_text_control(client: &mut Client, engine: &mut Engine, visible: bool) -> Vec<u8> {
    let world = client.world.as_mut().unwrap();
    let projection = world
        .client_camera_projection(engine, engine.size())
        .unwrap()
        .view_projection;
    let ui = client.session.world_ui.as_mut().unwrap();
    if visible {
        client
            .combat_text
            .prepare(ui, &projection, world.origin_wow());
    } else {
        ui.prepare_combat_text_bound(&mut CombatText::default(), &projection);
    }
    ui.prepare_render(engine);
    let (composer, gamma) = world.compose(engine).unwrap();
    composer
        .add_custom_pass(HookStage::AfterPostProcess, move |graph, bb| {
            ui.wire(graph, bb, gamma.get())
        })
        .render();
    engine.renderer.readback_pixels().unwrap()
}
fn changed_in(a: &[u8], b: &[u8], size: (u32, u32), bounds: [f32; 4]) -> usize {
    let [left, top, right, bottom] = bounds;
    let x0 = left.floor().max(0.) as usize;
    let y0 = top.floor().max(0.) as usize;
    let x1 = (right.ceil() as usize).min(size.0 as usize);
    let y1 = (bottom.ceil() as usize).min(size.1 as usize);
    (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| (y * size.0 as usize + x) * 4))
        .filter(|&i| {
            a[i..i + 3]
                .iter()
                .zip(&b[i..i + 3])
                .any(|(a, b)| a.abs_diff(*b) > 8)
        })
        .count()
}
pub(super) fn verify(
    client: &mut Client,
    engine: &mut Engine,
    harness: &Harness,
    elapsed: &mut Duration,
    player_create: &SessionEvent,
) {
    const TARGET: u64 = 0x43;
    let mut target = player_create.clone();
    let SessionEvent::ObjectCreate {
        guid,
        position,
        fields,
        ..
    } = &mut target
    else {
        unreachable!()
    };
    *guid = TARGET;
    position[0] += 2.;
    fields.merge(benilla_protocol::ObjectFields::from_pairs(&[
        (0, TARGET as u32),
        (1, 0),
    ]));
    harness.events.send(target).unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    for _ in 0..3 {
        step(client, engine, elapsed);
    }
    assert!(
        client
            .world
            .as_ref()
            .unwrap()
            .client_actor_model(TARGET)
            .is_some(),
        "real target body must be published before float admission"
    );
    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| s.run("SetCVar('CombatDamage','1')"))
            .unwrap();
    }
    let before = client.combat_text.diagnostics()["world_text"]["admitted"]
        .as_u64()
        .unwrap();
    let hit = benilla_protocol::messages::SpellDamageLog {
        target: TARGET,
        attacker: 0x42,
        spell_id: 133,
        damage: 777,
        school: 2,
        absorb: 0,
        resist: 0,
        periodic: false,
        blocked: 0,
        hit_info: 2,
    };
    harness
        .events
        .send(SessionEvent::SpellDamageLog(hit))
        .unwrap();
    for _ in 0..6 {
        step(client, engine, elapsed);
    }
    let text = client.combat_text.diagnostics();
    assert_eq!(
        text["world_text"]["admitted"].as_u64(),
        Some(before + 1),
        "real packet must traverse HostAction and source FCT consumer: {text}"
    );
    assert_eq!(
        text["world_text"]["projected"].as_u64(),
        Some(1),
        "actual posed target anchor must project: {text}"
    );
    assert_eq!(
        client
            .session
            .objects()
            .object(TARGET)
            .unwrap()
            .fields
            .unit_health(),
        Some(100),
        "confirmed combat log does not invent authoritative health writes"
    );
    let ui = client.session.world_ui.as_ref().unwrap();
    let quads = ui.combat_text_quad_count();
    let bounds = ui
        .combat_text_bounds()
        .expect("actual font atlas glyph bounds");
    let drawn = ui.diagnostics()["draws"].as_u64().unwrap();
    assert!(
        quads >= 3 && bounds[2] > bounds[0] && bounds[3] > bounds[1],
        "real shared-atlas glyph quads: {quads}, {bounds:?}"
    );
    let time = client.virtual_elapsed;
    let frames = client.frames;
    let with_text = compose_text_control(client, engine, true);
    let without_text = compose_text_control(client, engine, false);
    let without_draws = client.session.world_ui.as_ref().unwrap().diagnostics()["draws"]
        .as_u64()
        .unwrap();
    assert_eq!(
        drawn - without_draws,
        quads as u64,
        "the only append-band difference is the actual source glyph list"
    );
    let with_text_again = compose_text_control(client, engine, true);
    assert_eq!(client.virtual_elapsed, time);
    assert_eq!(client.frames, frames);
    let changed = changed_in(&with_text, &without_text, engine.size(), bounds);
    let changed_again = changed_in(&with_text_again, &without_text, engine.size(), bounds);
    assert!(changed > 12 && changed_again > 12, "same-clock real FCT atlas band must reach GPU pixels: {changed}/{changed_again}, bounds {bounds:?}");
    if let Some(folder) = std::env::var_os("MENILLA_NATIVE_EVIDENCE") {
        let folder = PathBuf::from(folder);
        let path = folder.join("menilla-native-world-text.json");
        super::super::super::worldview::guard_output_path(&path, &client.data).unwrap();
        for (name, pixels) in [
            ("world-text", &with_text),
            ("world-text-control", &without_text),
        ] {
            image::save_buffer(
                folder.join(format!("menilla-native-{name}.png")),
                pixels,
                engine.size().0,
                engine.size().1,
                image::ColorType::Rgba8,
            )
            .unwrap();
        }
        std::fs::write(path, serde_json::to_vec_pretty(&serde_json::json!({"scope":"existing installed native Glue/world/logout fixture; real channel packet and HostAction, posed NamePoint, shared atlas and gamma compositor; no account/socket", "text":text,"actual_quads":quads,"actual_bounds":bounds,"changed_pixels":changed,"changed_pixels_repeat":changed_again,"same_clock":true})).unwrap()).unwrap();
    }
    // Follow the actual lifetime rather than clearing a font/slot owner mid-world.
    for _ in 0..45 {
        step(client, engine, elapsed);
    }
    assert_eq!(
        client.combat_text.diagnostics()["world_text"]["active"].as_u64(),
        Some(0)
    );
    harness
        .events
        .send(SessionEvent::ObjectDestroyed(TARGET))
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    step(client, engine, elapsed);
}
