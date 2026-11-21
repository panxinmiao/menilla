use super::*;
use menilla_assets::ui::ServicePreview;

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet"]
fn installed_native_tabard_preview_updates_the_source_body_and_stock_pane() {
    let start = Destination {
        map: 90,
        position: [-733.636, 1.86838, -249.09],
        orientation: std::f32::consts::PI,
        label: "tabard native fixture",
    };
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture(start);
    let guid = client.session.objects().self_guid().unwrap();
    // A held zero-distance guid keeps the underlying interaction latch present.
    // The fixture tests what the native renderer displays after the server opens it.
    harness
        .events
        .send(SessionEvent::TabardVendorActivate(guid))
        .unwrap();
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "tabard body and preview",
        |client| {
            let preview = client.session.world_ui.as_ref().is_some_and(|ui| {
                ui.script.tabard_design().is_some()
                    && ui.script.character_panes().iter().any(|pane| {
                        pane.name.as_deref() == Some("TabardModel")
                            && pane.guid == guid
                            && pane.copy.is_some()
                    })
            });
            let painted = client
                .world
                .as_ref()
                .and_then(|w| w.client_actor_portrait(guid))
                .is_some_and(|actor| actor.key.contains("tabard_preview: true"));
            preview && painted
        },
    );
    let (rect, stretch) = {
        let ui = client.session.world_ui.as_ref().unwrap();
        let rect = ui
            .script
            .extract()
            .into_iter()
            .find_map(|q| {
                (ui.script.quad_owner_name(q.target).as_deref() == Some("TabardModel")
                    && matches!(q.content, benilla_ui::script::QuadContent::ModelPane { .. }))
                .then_some(q.rect)
                .flatten()
            })
            .unwrap();
        (rect, ui.source_screen().stretch)
    };
    let worn = engine.renderer.readback_pixels().unwrap();
    client
        .session
        .world_ui
        .as_mut()
        .unwrap()
        .set_service_preview(ServicePreview::Tabard, None);
    client.render(&mut engine).unwrap();
    let no_pane = engine.renderer.readback_pixels().unwrap();
    let (width, height) = engine.size();
    let scale = height as f32 / 768.;
    let left = (rect.left * scale * stretch).max(0.) as u32;
    let right = (rect.right * scale * stretch).min(width as f32) as u32;
    let top = ((768. - rect.top) * scale).max(0.) as u32;
    let bottom = ((768. - rect.bottom) * scale).min(height as f32) as u32;
    let changed = (top..bottom)
        .flat_map(|y| (left..right).map(move |x| ((y * width + x) * 4) as usize))
        .filter(|&i| worn[i..i + 3] != no_pane[i..i + 3])
        .count();
    assert!(changed > 500, "the stock tabard pane drew {changed} pixels");
    {
        let ui = client.session.world_ui.as_mut().unwrap();
        ui.script
            .hosted(&mut ui.host, |s| s.run("CloseTabardCreation()"))
            .unwrap();
    }
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "restore real tabard",
        |client| {
            client
                .world
                .as_ref()
                .and_then(|w| w.client_actor_portrait(guid))
                .is_some_and(|actor| actor.key.contains("tabard_preview: false"))
        },
    );
}
