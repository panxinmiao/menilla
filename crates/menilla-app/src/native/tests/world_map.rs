//! Native world-map marker with the original M binding and the actual model compositor.
use super::*;
use benilla_ui::script::{QuadContent, ARROW_MODEL};

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet"]
fn installed_native_world_map_binding_draws_the_player_arrow() {
    let (mut client, mut engine, mut elapsed, _, _) = transfer_fixture(Destination {
        map: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.75,
        label: "world-map arrow in Elwynn",
    });
    // Play the stock binding in a native widescreen viewport. The zone comes
    // from the actual streamed terrain, with no injected world-state area.
    engine.resize(1280, 720);
    client.resize((1280, 720));
    for _ in 0..10 {
        step(&mut client, &mut engine, &mut elapsed);
    }
    let northshire = client.session.catalogs.areas.name(9).unwrap().to_owned();
    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script.hosted(&mut ui.host, |s| {
            let (area, label) = s.eval::<(String, String)>(
                "return GetMinimapZoneText(), MinimapZoneText:GetText()"
            ).unwrap();
            assert_eq!(area, northshire, "area from the actual Northshire terrain");
            assert_eq!(label, northshire, "stock minimap's displayed zone");
            assert_eq!(
                s.eval::<String>("return GetBindingAction('M')").unwrap(),
                "TOGGLEWORLDMAP"
            );
            s.execute_binding("TOGGLEWORLDMAP", true).unwrap();
        });
    }
    step(&mut client, &mut engine, &mut elapsed);
    let (rect, stretch) = {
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
        let rect = arrow.rect.expect("stock player arrow has a screen rect");
        assert!(rect.width() > 0. && rect.height() > 0., "{rect:?}");
        (rect, ui.source_screen().stretch)
    };
    let with_arrow = engine.renderer.readback_pixels().unwrap();
    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| s.run("ShowWorldMapArrowFrame(nil)"))
            .unwrap();
    }
    client.render(&mut engine).unwrap();
    let without_arrow = engine.renderer.readback_pixels().unwrap();
    let (width, height) = engine.size();
    let seam = height as f32 / 768.;
    let left = (rect.left * seam * stretch).floor().max(0.) as u32;
    let right = (rect.right * seam * stretch).ceil().min(width as f32) as u32;
    let top = ((768. - rect.top) * seam).floor().max(0.) as u32;
    let bottom = ((768. - rect.bottom) * seam).ceil().min(height as f32) as u32;
    let changed = (top..bottom)
        .flat_map(|y| (left..right).map(move |x| ((y * width + x) * 4) as usize))
        .filter(|&i| with_arrow[i..i + 3] != without_arrow[i..i + 3])
        .count();
    assert!(
        changed > 10,
        "stock world-map arrow changed only {changed} pixels in {rect:?}"
    );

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
