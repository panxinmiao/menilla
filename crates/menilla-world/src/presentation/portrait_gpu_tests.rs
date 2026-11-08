//! Actual original M2/BLP portrait targets, independent of live character clocks.
use super::*;
#[test]
#[ignore = "requires installed read-only WoW MPQs and a headless GPU"]
fn installed_source_portrait_bakes_original_dressed_faces_and_parks_zero_clock() {
    let data = benilla_formats::wow_data().expect("installed source Data");
    let mut chain = benilla_formats::Chain::open(&data).unwrap();
    let catalog = benilla_formats::CharCreateCatalog::load(&mut chain).unwrap();
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(64, 64, None)).unwrap();
    let mut targets = Vec::new();
    for (sex, path) in [
        (0, r"Character\Human\Male\HumanMale.mdx"),
        (1, r"Character\Human\Female\HumanFemale.mdx"),
    ] {
        let mut request = menilla_assets::appearance::client::ClientAppearanceRequest {
            race: 1,
            sex,
            ..Default::default()
        };
        for item in catalog.start_outfit(1, 8, sex) {
            let slot = match item.inv_type {
                1 => 0,
                3 => 2,
                4 => 3,
                5 | 20 => 4,
                6 => 5,
                7 => 6,
                8 => 7,
                9 => 8,
                10 => 9,
                16 => 14,
                19 => 18,
                13 | 17 | 21 => 15,
                14 | 22 | 23 => 16,
                _ => continue,
            };
            request.equipment[slot] = menilla_assets::appearance::virtual_items::VirtualItem {
                display: item.display_id,
                inventory_type: Some(item.inv_type),
                ..Default::default()
            };
        }
        let appearance =
            menilla_assets::appearance::client::prepare(&mut chain, path, &request).unwrap();
        assert!(
            appearance
                .decoded
                .source_info
                .as_ref()
                .unwrap()
                .portrait
                .as_ref()
                .unwrap()
                .camera
                .is_some()
        );
        let published =
            menilla_assets::publish_decoded_model(&engine.assets, &appearance.decoded, None)
                .unwrap();
        let mut portrait = ActorPreview::source_portrait(&engine).unwrap();
        assert_eq!(portrait.renderer.headless_texture().unwrap().width(), 256);
        assert!(
            portrait
                .set_model(&engine, &published, None, Some(appearance.decoded))
                .unwrap()
        );
        for _ in 0..4 {
            portrait.render(&engine, 0., 1. / 60.).unwrap();
        }
        assert!(portrait.settled());
        assert_eq!(portrait.seconds, 0.);
        assert_eq!(portrait.material_clock.now(), 0.);
        let first = portrait.readback_pixels().unwrap();
        assert_eq!(first.len(), 256 * 256 * 4);
        let foreground = first
            .chunks_exact(4)
            .filter(|p| p[0] > 30 || p[1] > 30 || p[2] > 30)
            .count();
        assert!(
            foreground > 500,
            "real source face must occupy the target: {foreground}"
        );
        let frames = portrait.frames();
        for _ in 0..10 {
            portrait.render(&engine, 0., 0.5).unwrap();
        }
        assert_eq!(
            portrait.frames(),
            frames,
            "parked source output does no GPU draw"
        );
        assert_eq!(portrait.seconds, 0.);
        assert_eq!(portrait.material_clock.now(), 0.);
        let retained = portrait.readback_pixels().unwrap();
        let changed = retained.iter().zip(&first).filter(|(a, b)| a != b).count();
        assert!(
            retained.len() == first.len() && changed == 0,
            "parked original portrait pixels changed: bytes={changed}, before={}, after={}",
            first.len(),
            retained.len()
        );
        targets.push(first);
    }
    assert!(
        targets[0]
            .chunks_exact(4)
            .zip(targets[1].chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count()
            > 500,
        "independent actual subjects cannot share the player's image"
    );
}
