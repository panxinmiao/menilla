//! Native world-map marker with the original M binding and the actual model compositor.
use super::*;
use benilla_ui::script::{QuadContent, ARROW_MODEL};

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet"]
fn installed_native_world_map_binding_draws_the_player_arrow() {
    let start = Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.,
        label: "world-map arrow in Elwynn",
    };
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture(start);
    // Play the stock binding in a native widescreen viewport. The zone comes
    // from the actual streamed terrain, with no injected world-state area.
    engine.resize(1280, 720);
    client.resize((1280, 720));
    // A real character at the abbey has discovered this area. FrameXML
    // paints its map overlay at the same level as the arrow's model callback.
    let bit = client.session.catalogs.areas.get(9).unwrap().explore_flag;
    harness
        .events
        .send(SessionEvent::ObjectValues {
            guid: 0x42,
            fields: benilla_protocol::ObjectFields::from_pairs(&[(
                1111 + (bit / 32) as u16,
                1 << (bit % 32),
            )]),
        })
        .unwrap();
    harness.events.send(SessionEvent::ObjectUpdateEnd).unwrap();
    for _ in 0..10 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    let northshire = client.session.catalogs.areas.name(9).unwrap().to_owned();
    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script.hosted(&mut ui.host, |s| {
            let (area, label) = s
                .eval::<(String, String)>("return GetMinimapZoneText(), MinimapZoneText:GetText()")
                .unwrap();
            assert_eq!(area, northshire, "area from the actual Northshire terrain");
            assert_eq!(label, northshire, "stock minimap's displayed zone");
            assert_eq!(
                s.eval::<String>("return GetBindingAction('M')").unwrap(),
                "TOGGLEWORLDMAP"
            );
            s.execute_binding("TOGGLEWORLDMAP", true).unwrap();
            assert!(s.eval::<u32>("return GetNumMapOverlays()").unwrap() > 0);
        });
    }
    step(&mut client, &mut engine, &mut elapsed);
    let marker = |client: &mut Client, expected_facing: f32| {
        let ui = client.session.world_ui.as_mut().unwrap();
        let (visible, name, x, y) = ui.script.hosted(&mut ui.host, |s| {
            s.eval::<(bool, String, f32, f32)>(
                "local x,y=GetPlayerMapPosition('player'); return WorldMapFrame:IsVisible()==1, GetMapInfo(), x,y",
            ).unwrap()
        });
        assert!(
            visible
                && name == "Elwynn"
                && (0. ..=1.).contains(&x)
                && (0. ..=1.).contains(&y)
                && (x, y) != (0., 0.),
            "{name} at ({x},{y}), visible={visible}"
        );
        let arrow = ui.script.extract().into_iter().find(|q| {
            matches!(&q.content, QuadContent::ModelPane { model: Some(path), .. } if path.eq_ignore_ascii_case(ARROW_MODEL))
        }).expect("stock player arrow was not submitted");
        assert!(
            matches!(arrow.content, QuadContent::ModelPane { facing, .. }
            if (facing - expected_facing).abs() < 0.001),
            "expected heading {expected_facing}"
        );
        let rect = arrow.rect.expect("stock player arrow has a screen rect");
        let (u, v) = ui
            .script
            .world_map_uv_at((rect.left + rect.right) / 2., (rect.top + rect.bottom) / 2.)
            .expect("player marker hit inside the displayed map");
        assert!(
            (x - u).abs() < 0.005 && (y - v).abs() < 0.005,
            "player projected at ({x}, {y}), marker is at ({u}, {v})"
        );
        (rect, ui.source_screen().stretch)
    };
    let (rect, stretch) = marker(&mut client, start.orientation);
    let (width, height) = engine.size();
    let seam = height as f32 / 768.;
    let arrow_mask = |client: &mut Client, engine: &mut Engine| {
        let with_arrow = engine.renderer.readback_pixels().unwrap();
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| s.run("ShowWorldMapArrowFrame(nil)"))
            .unwrap();
        client.render(engine).unwrap();
        let without_arrow = engine.renderer.readback_pixels().unwrap();
        let mut mask = [[false; 32]; 32];
        for (j, row) in mask.iter_mut().enumerate() {
            for (i, sample) in row.iter_mut().enumerate() {
                let x = rect.left + rect.width() * ((i as f32 + 0.5) / 32.);
                let y = rect.top - rect.height() * ((j as f32 + 0.5) / 32.);
                let pixel =
                    (((768. - y) * seam) as u32 * width + (x * stretch * seam) as u32) as usize * 4;
                *sample = with_arrow[pixel..pixel + 3] != without_arrow[pixel..pixel + 3];
            }
        }
        mask
    };
    let north = arrow_mask(&mut client, &mut engine);
    assert!(north.iter().flatten().filter(|&&drawn| drawn).count() > 10);

    let west = std::f32::consts::FRAC_PI_2;
    harness
        .events
        .send(SessionEvent::Teleport {
            guid: 0x42,
            counter: 3,
            position: start.position,
            orientation: west,
        })
        .unwrap();
    for _ in 0..3 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    assert_eq!(
        marker(&mut client, west).0,
        rect,
        "turning moved the marker"
    );
    let turned = arrow_mask(&mut client, &mut engine);
    let (mut anticlockwise, mut unchanged, mut clockwise) = (0, 0, 0);
    for y in 0..32 {
        for x in 0..32 {
            let drawn = turned[y][x];
            anticlockwise += usize::from(drawn != north[x][31 - y]);
            unchanged += usize::from(drawn != north[y][x]);
            clockwise += usize::from(drawn != north[31 - x][y]);
        }
    }
    assert!(anticlockwise < unchanged && anticlockwise < clockwise,
        "quarter-turn mask mismatches: left {anticlockwise}, unturned {unchanged}, right {clockwise}");

    // A different continent has no projection for this player. FrameXML must
    // hide the same pane, then restore it when M reopens the current zone.
    let ui = client.session.world_ui.as_mut().unwrap();
    ui.script.hosted(&mut ui.host, |s| {
        s.run("ShowWorldMapArrowFrame(1); local c=GetCurrentMapContinent(); SetMapZoom(c == 1 and 2 or 1)")
            .unwrap();
    });
    step(&mut client, &mut engine, &mut elapsed);
    let ui = client.session.world_ui.as_mut().unwrap();
    let uv = ui.script.hosted(&mut ui.host, |s| {
        s.eval::<(f32, f32)>("return GetPlayerMapPosition('player')")
            .unwrap()
    });
    assert_eq!(uv, (0., 0.));
    assert!(!ui.script.extract().iter().any(|q| {
        matches!(&q.content, QuadContent::ModelPane { model: Some(path), .. } if path.eq_ignore_ascii_case(ARROW_MODEL))
    }));
    ui.script.hosted(&mut ui.host, |s| {
        s.execute_binding("TOGGLEWORLDMAP", true).unwrap();
        s.execute_binding("TOGGLEWORLDMAP", true).unwrap();
    });
    step(&mut client, &mut engine, &mut elapsed);
    let ui = client.session.world_ui.as_mut().unwrap();
    assert!(ui.script.extract().iter().any(|q| {
        matches!(&q.content, QuadContent::ModelPane { model: Some(path), .. } if path.eq_ignore_ascii_case(ARROW_MODEL))
    }));
}
