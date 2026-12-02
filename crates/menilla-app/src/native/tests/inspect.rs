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
    let first = client.session.world_ui.as_ref().unwrap().script.character_panes()
        .into_iter().find(|p| p.name.as_deref() == Some("InspectModelFrame")).unwrap();
    assert_eq!(first.guid, PEER);
    assert!(first.pending && first.copy.is_none(), "the build answers on the next feed");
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

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and headless Metal or another GPU; MemoryNet"]
fn installed_paperdoll_samples_sequence_offsets_and_rearms_stand_on_the_same_copy() {
    let start = Destination {
        map: 90,
        position: [-733.636, 1.86838, -249.09],
        orientation: std::f32::consts::PI,
        label: "paperdoll animation",
    };
    let (mut client, mut engine, mut elapsed, _harness, _) = transfer_fixture(start);
    let script = |client: &mut Client, lua: &str| {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script.hosted(&mut ui.host, |s| s.run(lua)).unwrap();
    };
    let copy = |client: &Client| {
        let ui = client.session.world_ui.as_ref().unwrap();
        let frame = ui.script.frame_handle("CharacterModelFrame").unwrap();
        ui.script.character_pane(frame).unwrap().copy
    };
    let freeze = |client: &mut Client, engine: &mut Engine, elapsed: &mut Duration| {
        step_with_clocks(client, engine, elapsed, Duration::ZERO, 0.);
    };
    script(
        &mut client,
        r#"
        ToggleCharacter("PaperDollFrame")
        paneLuaEnds = 0
        CharacterModelFrame:SetScript("OnAnimFinished", function() paneLuaEnds = paneLuaEnds + 1 end)
    "#,
    );
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "stock character copy built",
        |c| copy(c).is_some(),
    );

    // Use the actual HumanMale sequence band on the player whose copy this frame displays.
    let actor = client
        .world
        .as_ref()
        .unwrap()
        .client_actor_portrait(0x42)
        .unwrap();
    let rig = actor.decoded.source_rig.as_ref().unwrap();
    let death = rig
        .animations
        .iter()
        .find(|a| a.anim_id == 1)
        .expect("HumanMale Death");
    let span = death.end_ms - death.start_ms;
    assert!(span > 400 && death.variation_next.is_none());
    let fallen_at = span * 3 / 4;
    // A real rotation opens the pane's 100-ms turn window. Freeze inside it so
    // the ordinary paint-time return-to-Stand cannot preempt the requested pose.
    script(
        &mut client,
        "CharacterModelFrame:SetRotation(0); CharacterModelFrame:SetSequence(1)",
    );
    freeze(&mut client, &mut engine, &mut elapsed);
    let upright = engine.renderer.readback_pixels().unwrap();
    capture(&client, &mut engine, "paperdoll-sequence-start");
    let first = copy(&client).unwrap();
    assert_eq!(first.arm.anim_id, 1);

    script(
        &mut client,
        &format!("CharacterModelFrame:SetSequenceTime(1, {fallen_at})"),
    );
    freeze(&mut client, &mut engine, &mut elapsed);
    let fallen = engine.renderer.readback_pixels().unwrap();
    let seek = copy(&client).unwrap();
    assert_eq!((seek.arm.anim_id, seek.arm.offset_ms), (1, fallen_at));
    assert_eq!(seek.build, first.build);
    assert!(seek.arm.serial > first.arm.serial);
    let rect = client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .character_preview_rect()
        .unwrap();
    let (width, height) = engine.size();
    let rows = rect.min.y.max(0.) as u32..rect.max.y.min(height as f32) as u32;
    let cols = rect.min.x.max(0.) as u32..rect.max.x.min(width as f32) as u32;
    let changed = rows
        .flat_map(|y| cols.clone().map(move |x| ((y * width + x) * 4) as usize))
        .filter(|&i| (i..i + 3).any(|k| upright[k].abs_diff(fallen[k]) > 8))
        .count();
    assert!(
        changed > 100,
        "SetSequenceTime changed only {changed} pixels in the frozen paper doll"
    );
    eprintln!(
        "paperdoll source Death spans {span} ms; seeking to {fallen_at} ms changed {changed} pane pixels"
    );
    capture(&client, &mut engine, "paperdoll-sequence-time");

    // The booth reports a natural end on the following feed. Its internal callback
    // rearms Stand on the same copy. OnAnimFinished belongs to file-backed models.
    script(
        &mut client,
        &format!("CharacterModelFrame:SetSequenceTime(1, {})", span + 1),
    );
    let expiring = copy(&client).unwrap();
    freeze(&mut client, &mut engine, &mut elapsed);
    assert_eq!(
        copy(&client),
        Some(expiring),
        "answer must wait for the next feed"
    );
    freeze(&mut client, &mut engine, &mut elapsed);
    let returned = copy(&client).unwrap();
    assert_eq!(returned.build, expiring.build);
    assert_eq!(returned.arm.anim_id, 0);
    assert!(returned.arm.blend && returned.arm.serial > expiring.arm.serial);

    // A second end is now queued. Hide, rebuild and arm in the same script call.
    // The previous copy's answer must never replace the new copy's requested Run.
    script(
        &mut client,
        &format!("CharacterModelFrame:SetSequenceTime(1, {})", span + 1),
    );
    freeze(&mut client, &mut engine, &mut elapsed);
    script(&mut client, "HideUIPanel(CharacterFrame)");
    assert!(copy(&client).is_none());
    script(
        &mut client,
        r#"
        ToggleCharacter("PaperDollFrame")
        CharacterModelFrame:SetUnit("player")
        CharacterModelFrame:SetRotation(0)
        CharacterModelFrame:SetSequence(5)
    "#,
    );
    for _ in 0..3 {
        freeze(&mut client, &mut engine, &mut elapsed);
    }
    let reopened = copy(&client).unwrap();
    assert!(reopened.build > returned.build);
    assert_eq!(reopened.arm.anim_id, 5);

    // Addons can create an unnamed PlayerModel with the same GUID on another handle.
    script(
        &mut client,
        r#"
        local p = CreateFrame("PlayerModel", nil, UIParent)
        paneTestPreview = p
        p:SetWidth(90) p:SetHeight(120) p:SetPoint("RIGHT", UIParent, "RIGHT")
        p:SetUnit("player") p:SetRotation(0) p:SetSequenceTime(1, 60000)
    "#,
    );
    let anon = client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .character_panes()
        .into_iter()
        .find(|p| p.name.is_none() && p.guid == 0x42 && p.pending)
        .expect("visible anonymous PlayerModel requested its own copy")
        .handle;
    for _ in 0..4 {
        freeze(&mut client, &mut engine, &mut elapsed);
    }
    let ui = client.session.world_ui.as_ref().unwrap();
    let anon_stand = ui.script.character_pane(anon).unwrap().copy.unwrap();
    assert_eq!(anon_stand.arm.anim_id, 0);
    assert!(
        anon_stand.arm.serial >= 3,
        "the queued arm finished on the anonymous copy"
    );
    assert_eq!(copy(&client), Some(reopened));

    assert_eq!(
        client
            .session
            .world_ui
            .as_ref()
            .unwrap()
            .script
            .eval::<u32>("return paneLuaEnds")
            .unwrap(),
        0
    );
}

#[test]
#[ignore = "requires installed stock PaperDollFrame and a headless GPU; MemoryNet"]
fn installed_paperdoll_refresh_copies_current_weapon_placement() {
    const ME: u64 = 0x42;
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture_at_size(
        Destination {
            map: 90,
            position: [-733.636, 1.86838, -249.09],
            orientation: std::f32::consts::PI,
            label: "paperdoll sheath copy",
        },
        None,
        [],
        (1024, 768),
    );
    let mut sword = crate::client::tests::item_info("Raider Shortsword");
    sword.class = 2;
    sword.subclass = 7;
    sword.inventory_type = 21;
    sword.display_info_id = 2398;
    sword.sheath = 3;
    for message in [
        SessionEvent::ItemTemplate {
            entry: 2496,
            info: Some(Box::new(sword)),
        },
        SessionEvent::ObjectValues {
            guid: ME,
            fields: ObjectFields::from_pairs(&[(260 + 12 * 15, 2496)]),
        },
        SessionEvent::ObjectUpdateEnd,
    ] {
        harness.events.send(message).unwrap();
    }
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "equipped sword published",
        |c| {
            c.world
                .as_ref()
                .and_then(|w| w.client_actor_portrait(ME))
                .is_some_and(|p| {
                    p.decoded.metadata["appearance"]["equipment"][15]["display"].as_u64()
                        == Some(2398)
                })
        },
    );
    let world = client.world.as_ref().unwrap();
    let equipment = menilla_world::runtime::source_equipment::binding(
        engine.scene_manager.active_scene().unwrap(),
        world.client_actor_root(ME).unwrap(),
    )
    .unwrap();
    assert_eq!(
        equipment.hand_grip(),
        [false, false],
        "stowed in its hip socket"
    );
    let script = |client: &mut Client, lua: &str| {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script.hosted(&mut ui.host, |s| s.run(lua)).unwrap();
    };
    script(&mut client, r#"ToggleCharacter("PaperDollFrame")"#);
    let frame = client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .script
        .frame_handle("CharacterModelFrame")
        .unwrap();
    let build = |c: &Client| {
        c.session
            .world_ui
            .as_ref()
            .unwrap()
            .script
            .character_pane(frame)
            .unwrap()
            .copy
            .map(|copy| copy.build)
    };
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "stock paper doll visible",
        |c| build(c).is_some(),
    );
    let first_build = build(&client).unwrap();
    let sample = |client: &mut Client, engine: &mut Engine, elapsed: &mut Duration, name: &str| {
        script(
            client,
            "CharacterModelFrame:SetRotation(0); CharacterModelFrame:SetSequenceTime(3, 0)",
        );
        step_with_clocks(client, engine, elapsed, Duration::ZERO, 0.);
        capture(client, engine, name);
        engine.renderer.readback_pixels().unwrap()
    };
    let stowed = sample(&mut client, &mut engine, &mut elapsed, "paperdoll-stowed");
    // The same instantaneous request used by combat changes the live socket
    // without the manual draw ceremony's per-arm swap notification.
    client.session.request_sheath(ME, 1);
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "live sword drawn",
        |_| equipment.hand_grip() == [true, false],
    );
    let held_copy = sample(
        &mut client,
        &mut engine,
        &mut elapsed,
        "paperdoll-still-stowed",
    );
    assert_eq!(build(&client), Some(first_build));
    script(&mut client, "CharacterModelFrame:RefreshUnit()");
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "new copy of drawn weapon",
        |c| build(c).is_some_and(|b| b > first_build),
    );
    let refreshed = sample(&mut client, &mut engine, &mut elapsed, "paperdoll-drawn");
    // A manual draw or stow delivers the actual hand swap to visible mirrors.
    script(&mut client, "ToggleSheath()");
    for _ in 0..180 {
        step(&mut client, &mut engine, &mut elapsed);
        if equipment.hand_grip() == [false, false] {
            break;
        }
    }
    assert_eq!(equipment.hand_grip(), [false, false]);
    step_with_clocks(&mut client, &mut engine, &mut elapsed, Duration::ZERO, 0.);
    let manual = sample(&mut client, &mut engine, &mut elapsed, "paperdoll-manual-stow");
    let rect = client
        .session
        .world_ui
        .as_ref()
        .unwrap()
        .character_preview_rect()
        .unwrap();
    let (width, height) = engine.size();
    let different = |a: &[u8], b: &[u8]| {
        (rect.min.y.max(0.) as u32..rect.max.y.min(height as f32) as u32)
            .flat_map(|y| {
                (rect.min.x.max(0.) as u32..rect.max.x.min(width as f32) as u32)
                    .map(move |x| ((y * width + x) * 4) as usize)
            })
            .filter(|&i| (i..i + 3).any(|k| a[k].abs_diff(b[k]) > 8))
            .count()
    };
    let kept = different(&stowed, &held_copy);
    let moved = different(&held_copy, &refreshed);
    let restored = different(&stowed, &manual);
    eprintln!(
        "PaperDollFrame combat draw = {kept} pixels; refresh = {moved}; manual stow vs original = {restored}"
    );
    assert!(moved > 100, "rebuilt copy changed at only {moved} pixels");
    assert!(kept < moved / 10, "existing copy changed at {kept} pixels");
    assert!(restored < moved / 10, "manual stow failed to restore {restored} pixels");
}
