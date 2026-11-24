use super::*;
use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields};

const PEER: u64 = 0x43;

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet"]
fn installed_native_inspect_draws_the_peer_in_the_stock_model_pane() {
    let start = Destination {
        map: 90,
        position: [-733.636, 1.86838, -249.09],
        orientation: std::f32::consts::PI,
        label: "inspect native fixture",
    };
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture(start);
    let peer_display = client.session.catalogs.create.body_display(1, 1).unwrap();
    let send = |event| harness.events.send(event).unwrap();
    let [x, y, z] = start.position;
    send(SessionEvent::ObjectCreate {
        guid: PEER,
        kind: EntityKind::Player,
        display_id: Some(peer_display),
        position: [x + 2., y, z],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (2, 0x19),
            (4, 1f32.to_bits()),
            (22, 100),
            (28, 100),
            (34, 1),
            (35, 1),
            (36, 0x010101),
            (131, peer_display),
            (132, peer_display),
        ])
        .into_created(ObjectType::Player),
    });
    send(SessionEvent::PlayerName {
        guid: PEER,
        name: "Inspectnative".into(),
        race: 1,
        class: 1,
        gender: 1,
    });
    send(SessionEvent::ObjectUpdateEnd);
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "inspect peer ready",
        |client| {
            client.world.as_ref().is_some_and(|w| {
                w.client_actor_portrait(PEER)
                    .is_some_and(|actor| actor.display == peer_display)
            })
        },
    );

    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| {
                s.run(r#"TargetByName("Inspectnative", true); InspectUnit("target")"#)
            })
            .unwrap();
    }
    step(&mut client, &mut engine, &mut elapsed);
    let (rect, stretch) = {
        let ui = client.session.world_ui.as_ref().unwrap();
        let pane = ui
            .script
            .character_panes()
            .into_iter()
            .find(|p| p.name.as_deref() == Some("InspectModelFrame"))
            .unwrap();
        assert_eq!(pane.guid, PEER);
        assert!(pane.copy.is_some());
        assert!((pane.facing - 0.61).abs() < 0.0001);
        let rect = ui
            .script
            .extract()
            .into_iter()
            .find_map(|q| {
                (ui.script.quad_owner_name(q.target).as_deref() == Some("InspectModelFrame")
                    && matches!(q.content, benilla_ui::script::QuadContent::ModelPane { .. }))
                .then_some(q.rect)
                .flatten()
            })
            .unwrap();
        (rect, ui.source_screen().stretch)
    };

    // Compare the same frame's model region with only that GPU binding removed.
    let with_actor = engine.renderer.readback_pixels().unwrap();
    render_stock_pane_control(&mut client, &mut engine, |ui| ui.set_inspect_preview(None));
    let control = engine.renderer.readback_pixels().unwrap();
    let (width, height) = engine.size();
    let scale = height as f32 / 768.;
    let left = (rect.left * scale * stretch).max(0.) as u32;
    let right = (rect.right * scale * stretch).min(width as f32) as u32;
    let top = ((768. - rect.top) * scale).max(0.) as u32;
    let bottom = ((768. - rect.bottom) * scale).min(height as f32) as u32;
    let changed = (top..bottom)
        .flat_map(|y| (left..right).map(move |x| ((y * width + x) * 4) as usize))
        .filter(|&i| with_actor[i..i + 3] != control[i..i + 3])
        .count();
    assert!(
        changed > 500,
        "the stock pane drew {changed} changed pixels"
    );
}

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet"]
fn installed_native_paperdoll_draws_the_player_in_the_stock_model_pane() {
    let start = Destination {
        map: 90,
        position: [-733.636, 1.86838, -249.09],
        orientation: std::f32::consts::PI,
        label: "paperdoll native fixture",
    };
    let (mut client, mut engine, mut elapsed, _, _) = transfer_fixture(start);
    assert!(client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .character_preview_rect()
        .is_none());
    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |script| {
                script.run(
                    r#"ToggleCharacter("PaperDollFrame")
                    CharacterModelFrame:SetRotation(0.61)"#,
                )
            })
            .unwrap();
    }
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "paperdoll pose ready",
        |client| {
            client.session.world_ui.as_ref().is_some_and(|ui| {
                ui.script.character_panes().into_iter().any(|pane| {
                    pane.name.as_deref() == Some("CharacterModelFrame")
                        && pane.guid == 0x42
                        && pane.copy.is_some()
                })
            })
        },
    );
    let ui = client.session.world_ui.as_ref().unwrap();
    let rect = ui
        .character_preview_rect()
        .expect("stock PaperDoll model rect");
    assert!((ui.character_preview_facing() - 0.61).abs() < 0.0001);
    let with_model = engine.renderer.readback_pixels().unwrap();
    render_stock_pane_control(&mut client, &mut engine, |ui| {
        ui.set_character_retained_preview(None);
    });
    let without_model = engine.renderer.readback_pixels().unwrap();
    let (width, height) = engine.size();
    let left = rect.min.x.max(0.) as u32;
    let right = rect.max.x.min(width as f32) as u32;
    let top = rect.min.y.max(0.) as u32;
    let bottom = rect.max.y.min(height as f32) as u32;
    let changed = (top..bottom)
        .flat_map(|y| (left..right).map(move |x| ((y * width + x) * 4) as usize))
        .filter(|&i| with_model[i..i + 3] != without_model[i..i + 3])
        .count();
    assert!(
        changed > 500,
        "the stock PaperDoll model drew {changed} changed pixels"
    );
}
