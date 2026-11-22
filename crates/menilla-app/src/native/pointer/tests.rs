use super::*;

#[test]
fn actual_lua_cursor_writes_are_sticky_reset_to_targeting_base_and_wait_under_cover() {
    let mut script = UiScript::new().unwrap();
    let mut mode = Mode::default();
    let mut facts = Facts {
        stem: "Attack".into(),
        ..Default::default()
    };
    mode.advance(Some(&mut script), &facts, false, false);
    assert_eq!(mode.displayed, "Attack");
    script.run("ShowInspectCursor()").unwrap();
    mode.advance(Some(&mut script), &facts, true, false);
    assert_eq!(mode.displayed, "Inspect");
    mode.advance(Some(&mut script), &facts, true, false);
    assert_eq!(
        mode.displayed, "Inspect",
        "no FrameXML write preserves the last mode"
    );
    facts.targeting = true;
    mode.advance(Some(&mut script), &facts, true, false);
    assert_eq!(
        mode.displayed, "Cast",
        "base changes restore even under held UI focus"
    );
    script.run("SetCursor('ATTACK_CURSOR')").unwrap();
    mode.advance(Some(&mut script), &facts, true, true);
    assert_eq!(mode.displayed, "Point");
    mode.advance(Some(&mut script), &facts, true, false);
    assert_eq!(
        mode.displayed, "Attack",
        "cover did not consume the queued actual VM write"
    );
    script.run("ResetCursor()").unwrap();
    mode.advance(Some(&mut script), &facts, true, false);
    assert_eq!(mode.displayed, "Cast");
    facts.stem = "Point".into();
    mode.advance(Some(&mut script), &facts, false, false);
    assert_eq!(
        mode.displayed, "Cast",
        "a classifier clear restores the source base"
    );
    mode.advance(Some(&mut script), &facts, true, false);
    script.run("ShowInspectCursor()").unwrap();
    mode.advance(Some(&mut script), &facts, true, false);
    let mut fresh = UiScript::new().unwrap();
    mode.advance(Some(&mut fresh), &Facts::default(), true, false);
    assert_eq!(
        mode.displayed, "Point",
        "new source VM cannot inherit the prior session memo"
    );
}

#[test]
fn actual_glue_show_hide_last_write_follows_look_and_cinematic_edges_and_focus() {
    let script = UiScript::new_glue().unwrap();
    let _ = script.take_glue_pointer_calls();
    let mut device = Device::default();
    device.advance(true, false, []);
    assert!(device.hides(false));
    assert!(!device.hides(true));
    script
        .run("HideCursor(); ShowCursor(); HideCursor()")
        .unwrap();
    device.advance(true, true, script.take_glue_pointer_calls());
    assert!(
        device.hides(true),
        "explicit hide survives look relinquishing the OS pointer"
    );
    device.advance(false, false, []);
    assert!(!device.hides(false));
    script.run("HideCursor(); ShowCursor()").unwrap();
    device.advance(true, false, script.take_glue_pointer_calls());
    assert!(
        !device.hides(false),
        "last actual device call wins after the look edge"
    );
    device.advance(true, true, []);
    assert!(
        device.hides(true),
        "cinematic hide is independent of look focus release"
    );
}

#[test]
fn actual_glue_verbs_and_backend_device_calls_preserve_one_fifo() {
    let script = UiScript::new_glue().unwrap();
    let _ = script.take_glue_pointer_calls();
    let mut device = Device::default();
    script.run("HideCursor()").unwrap();
    script.queue_pointer_call(true);
    script.run("HideCursor()").unwrap();
    device.advance(false, false, script.take_glue_pointer_calls());
    assert!(
        device.hides(false),
        "actual glue hide -> backend show -> later glue hide remains FIFO"
    );
    script.queue_pointer_call(true);
    device.advance(false, false, script.take_glue_pointer_calls());
    assert!(
        !device.hides(false),
        "leave show without a later caller still wins"
    );
}

#[test]
fn actual_world_leave_show_releases_cinematic_hide_without_an_empty_world_snapshot() {
    let script = UiScript::new().unwrap();
    assert!(
        script
            .eval::<bool>("return HideCursor == nil and ShowCursor == nil")
            .unwrap()
    );
    let mut device = Device::default();
    device.advance(false, true, []);
    assert!(device.hides(false));
    // Source abandon_cinematic_on_leave_world shows the device even when no
    // cinematic was playing. Its backend call is not a world Lua global.
    script.queue_pointer_call(true);
    device.advance(false, false, script.take_glue_pointer_calls());
    assert!(!device.hides(false));
    device.advance(false, true, []);
    assert!(
        device.hides(false),
        "a later real cinematic start hides again"
    );
}

#[test]
#[ignore = "requires read-only installed stock FrameXML/BLPs and a headless GPU; no network/account"]
fn installed_stock_pointer_outputs_original_modes_custom_payload_and_cover_without_atlas_aliases() {
    use myth::{prelude::*, renderer::graph::core::HookStage};
    use std::{path::PathBuf, time::Duration};
    std::env::set_var("WOW_NOSOUND", "1");
    let data = PathBuf::from(std::env::var_os("MYTH_WOW_DATA").expect("MYTH_WOW_DATA"));
    let profile = CursorProfile::new();
    let (mut session, _harness) =
        crate::client::world_input::pointer::tests::source_entry_session_with_state(
            data,
            (320, 240),
            Some(profile.0.clone()),
        );
    let connected = session.pump(Duration::from_millis(10), 0.01).unwrap();
    assert!(connected.errors.is_empty(), "{:?}", connected.errors);
    session.entry_cover_presented();
    let installed = session.pump(Duration::from_millis(20), 0.01).unwrap();
    assert!(installed.errors.is_empty(), "{:?}", installed.errors);
    assert_eq!(
        session
            .world_ui
            .as_ref()
            .unwrap()
            .script
            .eval::<Option<i64>>("return MenillaCursorAtLoad")
            .unwrap(),
        Some(1),
        "the actual AddOn's top-level SetCursor must work before input/render"
    );
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(320, 240, None)).unwrap();
    let scene = engine.scene_manager.create_active();
    let camera = scene.add_camera(Camera::new_perspective(45., 320. / 240., 0.1));
    scene.active_camera = Some(camera);
    scene.set_background_color(0., 0., 0.);
    engine.update(0.);
    let mut pointer = PointerHost::new(session.cursor_files());
    let mut picking = ClientPicking::default();
    let mut gamma = menilla_world::presentation::SourceGammaPresentation::default();
    let render =
        |ui: &mut StockUi<ClientHost>,
         pointer: &PointerHost,
         engine: &mut Engine,
         gamma: &mut menilla_world::presentation::SourceGammaPresentation| {
            ui.prepare_render(engine);
            pointer.append_ui(ui);
            gamma
                .compose(engine)
                .unwrap()
                .add_custom_pass(HookStage::AfterPostProcess, move |graph, bb| {
                    ui.wire(graph, bb, None)
                })
                .render();
            engine.renderer.readback_pixels().unwrap()
        };
    let ui = session.active_ui_mut().unwrap();
    ui.script.run("ResetCursor()").unwrap();
    pointer
        .frame(
            &engine,
            None,
            Some(ui),
            &mut picking,
            None,
            false,
            false,
            true,
        )
        .unwrap();
    for _ in 0..3 {
        let _ = render(ui, &pointer, &mut engine, &mut gamma);
    }
    let no_cursor = render(ui, &pointer, &mut engine, &mut gamma);
    assert_eq!(
        no_cursor,
        render(ui, &pointer, &mut engine, &mut gamma),
        "same-clock actual FrameXML full/full control"
    );
    pointer
        .frame(
            &engine,
            None,
            Some(ui),
            &mut picking,
            Some([12., 12.]),
            false,
            false,
            true,
        )
        .unwrap();
    assert_eq!(pointer.pictures.selected_key(), Some("Point"));
    let point = render(ui, &pointer, &mut engine, &mut gamma);
    let extent = pointer.pictures.picture("Point").unwrap().0;
    let mut count = 0;
    for (index, (a, b)) in no_cursor
        .chunks_exact(4)
        .zip(point.chunks_exact(4))
        .enumerate()
    {
        if a != b {
            count += 1;
            let (x, y) = (index % 320, index / 320);
            assert!(
                (12..12 + extent[0]).contains(&x) && (12..12 + extent[1]).contains(&y),
                "only the actual source cursor rectangle changes"
            );
        }
    }
    assert!(
        count > 0,
        "real Point BLP reached original source UI GPU pass"
    );
    ui.script.run("ShowInspectCursor()").unwrap();
    pointer
        .frame(
            &engine,
            None,
            Some(ui),
            &mut picking,
            Some([12., 12.]),
            false,
            false,
            true,
        )
        .unwrap();
    assert_eq!(pointer.pictures.selected_key(), Some("Inspect"));
    let inspect = render(ui, &pointer, &mut engine, &mut gamma);
    assert_ne!(point, inspect);
    // The original VM checks actual image dimensions before admitting mode41.
    ui.script
        .run(r"SetCursor([[Interface\Cursor\Attack.tga]])")
        .unwrap();
    pointer
        .frame(
            &engine,
            None,
            Some(ui),
            &mut picking,
            Some([12., 12.]),
            false,
            false,
            true,
        )
        .unwrap();
    let custom_key = "custom:Interface\\Cursor\\Attack.tga";
    assert_eq!(pointer.pictures.selected_key(), Some(custom_key));
    assert_eq!(
        pointer.pictures.picture(custom_key),
        pointer.pictures.picture("Attack")
    );
    let custom = render(ui, &pointer, &mut engine, &mut gamma);
    assert_ne!(custom, inspect);

    let addon_cursor = r"interface\ADDONS\CURSORPROBE\Picture.tga";
    assert!(
        ui.script
            .eval::<bool>(&format!("return SetCursor([[{addon_cursor}]]) == 1"))
            .unwrap()
    );
    assert!(
        ui.script
            .eval::<bool>(
                r"return SetCursor([[Interface/AddOns/CursorProbe/Picture.tga]]) == nil
                    and SetCursor([[Interface\AddOns\CursorProbe\OnlyTga.tga]]) == nil
                    and SetCursor([[Interface\AddOns\CursorProbe\TooSmall.blp]]) == nil",
            )
            .unwrap(),
        "archive-only, TGA-only and non-32px pictures leave the cursor unchanged"
    );
    pointer
        .frame(
            &engine,
            None,
            Some(ui),
            &mut picking,
            Some([12., 12.]),
            false,
            false,
            true,
        )
        .unwrap();
    let addon_key = format!("custom:{addon_cursor}");
    assert_eq!(pointer.pictures.selected_key(), Some(addon_key.as_str()));
    let (size, rgba) = pointer.pictures.picture(&addon_key).unwrap();
    assert_eq!(size, [32, 32]);
    assert_eq!(&rgba[..4], &[247, 19, 217, 255]);
    let loose = render(ui, &pointer, &mut engine, &mut gamma);
    let color = &loose[(16 * 320 + 16) * 4..][..4];
    assert!(
        color[0] > 220 && color[1] < 40 && color[2] > 180,
        "{color:?}"
    );

    // A genuine script payload owns its UI host slot and loads loose art even
    // when its reference names a different extension.
    ui.script.set_container(
        0,
        Some(benilla_ui::script::ContainerState {
            num_slots: 1,
            slots: [(
                1,
                benilla_ui::script::ContainerSlot {
                    item_id: 6948,
                    guid: 0x6948,
                    count: 1,
                    texture: Some(r"Interface\AddOns\CursorProbe\Hold.dds".into()),
                    ..Default::default()
                },
            )]
            .into(),
            ..Default::default()
        }),
    );
    ui.script.run("PickupContainerItem(0,1)").unwrap();
    assert!(ui.script.cursor_payload().is_some());
    pointer
        .frame(
            &engine,
            None,
            Some(ui),
            &mut picking,
            Some([12., 12.]),
            false,
            false,
            true,
        )
        .unwrap();
    let key = pointer.pictures.selected_key().unwrap();
    assert!(key.starts_with("payload:"));
    let (size, rgba) = pointer.pictures.picture(key).unwrap();
    assert_eq!(size, [32, 32]);
    assert_eq!(&rgba[..4], &[13, 239, 219, 255]);
    assert!(rgba.iter().skip(3).step_by(4).all(|a| *a == 255));
    let payload = render(ui, &pointer, &mut engine, &mut gamma);
    let color = &payload[(16 * 320 + 16) * 4..][..4];
    assert!(
        color[0] < 35 && color[1] > 200 && color[2] > 185,
        "{color:?}"
    );
    assert_eq!(
        ui.textures.len(),
        ui.render.textures.len(),
        "cursor insertion preserves the actual UI texture prefix"
    );
    let held = ui.script.cursor_item().unwrap();
    pointer
        .frame(
            &engine,
            None,
            Some(ui),
            &mut picking,
            Some([12., 12.]),
            false,
            true,
            true,
        )
        .unwrap();
    assert_eq!(pointer.pictures.selected_key(), Some("Point"));
    assert_eq!(
        ui.script.cursor_item().unwrap().guid,
        held.guid,
        "cover policy does not mutate source payload ownership"
    );
    let mut cover = super::super::cover::Cover::new(&session.chain());
    cover.active = true;
    cover.prepare((320, 240), true);
    pointer.append_cover(&mut cover, (320, 240));
    assert_eq!(cover.render.draws.last().unwrap().corners[0], [12., 12.]);
    pointer
        .frame(
            &engine,
            None,
            session.active_ui_mut(),
            &mut picking,
            None,
            false,
            true,
            true,
        )
        .unwrap();
    cover.prepare((320, 240), true);
    let unpointed = cover.render.draws.len();
    pointer.append_cover(&mut cover, (320, 240));
    assert_eq!(
        cover.render.draws.len(),
        unpointed,
        "absent physical cursor adds no capture pointer"
    );
}

struct CursorProfile(std::path::PathBuf);

impl CursorProfile {
    fn new() -> Self {
        let home = std::env::temp_dir().join(format!(
            "menilla-addon-cursor-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir(&home).unwrap();
        let profile = Self(home);
        let dir = profile.0.join("AddOns").join("CursorProbe");
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, bytes: &[u8]| std::fs::write(dir.join(name), bytes).unwrap();
        write("CursorProbe.toc", b"## Interface: 11200\nCursor.lua\n");
        write(
            "Cursor.lua",
            br"MenillaCursorAtLoad = SetCursor([[interface\addons\cursorprobe\picture.tga]])",
        );
        write("Picture.BLP", &cursor_blp(32, [247, 19, 217]));
        write("TooSmall.BLP", &cursor_blp(16, [13, 239, 219]));
        write("Hold.BLP", &cursor_blp(16, [13, 239, 219]));
        let mut tga = vec![0; 18];
        tga[2] = 2; // Uncompressed RGBA.
        tga[12] = 32;
        tga[14] = 32;
        tga[16] = 32;
        tga[17] = 0x28;
        tga.extend([219, 239, 13, 255].repeat(32 * 32));
        write("Picture.tga", &tga);
        write("OnlyTga.tga", &tga);
        profile
    }
}
impl Drop for CursorProfile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn cursor_blp(size: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut bytes = vec![0; 1172 + (size * size) as usize];
    bytes[..4].copy_from_slice(b"BLP2");
    bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
    bytes[8] = 1;
    bytes[12..16].copy_from_slice(&size.to_le_bytes());
    bytes[16..20].copy_from_slice(&size.to_le_bytes());
    bytes[20..24].copy_from_slice(&1172u32.to_le_bytes());
    bytes[84..88].copy_from_slice(&(size * size).to_le_bytes());
    bytes[148..151].copy_from_slice(&[rgb[2], rgb[1], rgb[0]]);
    bytes
}
