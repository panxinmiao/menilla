use super::*;
use benilla_ui::script::{ContainerSlot, ContainerState};

fn held_item() -> UiScript {
    let mut script = UiScript::new().unwrap();
    script.keep_calls();
    script.set_container(
        0,
        Some(ContainerState {
            num_slots: 1,
            slots: [(
                1,
                ContainerSlot {
                    item_id: 1234,
                    guid: 0x202,
                    count: 1,
                    texture: Some("held-picture".into()),
                    ..Default::default()
                },
            )]
            .into(),
            ..Default::default()
        }),
    );
    script.run("PickupContainerItem(0,1)").unwrap();
    assert!(script.cursor_item().is_some());
    script
}

fn bounds(ctx: &egui::Context, output: egui::FullOutput) -> egui::Rect {
    ctx.tessellate(output.shapes, output.pixels_per_point)
        .into_iter()
        .filter_map(|primitive| match primitive.primitive {
            egui::epaint::Primitive::Mesh(mesh) => Some(mesh.calc_bounds()),
            _ => None,
        })
        .fold(egui::Rect::NOTHING, |a, b| a.union(b))
        * output.pixels_per_point
}

#[test]
fn explicit_payload_extent_preserves_default_hotspot_and_cursor_lifecycle_at_each_dpi() {
    for dpi in [1., 1.5, 2.] {
        let ctx = egui::Context::default();
        let mut pictures = CursorPictures::empty();
        pictures.payload_images.insert(
            "held-picture".into(),
            ctx.load_texture(
                "fixture",
                egui::ColorImage::filled([32, 32], egui::Color32::WHITE),
                egui::TextureOptions::LINEAR,
            ),
        );
        let mut script = held_item();
        let held = script.cursor_item().unwrap();
        for (extent, legacy) in [([32., 32.], true), ([48., 40.], false)] {
            let mut input = egui::RawInput::default();
            input
                .viewports
                .get_mut(&input.viewport_id)
                .unwrap()
                .native_pixels_per_point = Some(dpi);
            let output = ctx.run_ui(input, |root| {
                let drawn = if legacy {
                    pictures.draw_payload(
                        root.ctx(),
                        &script,
                        Some([240., 180.]),
                        true,
                        false,
                        false,
                    )
                } else {
                    pictures.draw_payload_sized(
                        root.ctx(),
                        &script,
                        Some([240., 180.]),
                        true,
                        false,
                        false,
                        extent,
                    )
                };
                assert!(drawn);
            });
            assert!(pictures.payload_active());
            assert_eq!(script.cursor_item().unwrap().guid, held.guid);
            let rendered = bounds(&ctx, output);
            assert!((rendered.min - egui::pos2(240., 180.)).length() < 0.01);
            assert!((rendered.size() - egui::vec2(extent[0], extent[1])).length() < 0.01);
        }
        for (focused, looking, covered) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let _ = ctx.run_ui(egui::RawInput::default(), |root| {
                assert!(!pictures.draw_payload_sized(
                    root.ctx(),
                    &script,
                    Some([240., 180.]),
                    focused,
                    looking,
                    covered,
                    [48., 40.]
                ));
            });
            assert!(!pictures.payload_active());
            assert_eq!(script.cursor_item().unwrap().guid, held.guid);
        }
        script.clear_cursor_payload();
        let _ = ctx.run_ui(egui::RawInput::default(), |root| {
            assert!(!pictures.draw_payload_sized(
                root.ctx(),
                &script,
                Some([240., 180.]),
                true,
                false,
                false,
                [48., 40.]
            ));
        });
        assert!(!pictures.payload_active());
    }
}
