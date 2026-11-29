use super::*;

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "requires installed stock FrameXML (MYTH_WOW_DATA) and a headless GPU"]
fn adjacent_hud_batches_match_the_single_quad_painter() {
    use myth::prelude::{Camera, Engine, RendererInitConfig, RendererSettings};
    use myth::renderer::{graph::core::HookStage, RenderPath};
    use myth::resources::AntiAliasingMode;

    let size = (960, 640);
    let mut engine = Engine::new(
        RendererInitConfig::default(),
        RendererSettings {
            path: RenderPath::HighFidelity,
            ..Default::default()
        },
    );
    pollster::block_on(engine.init_headless(size.0, size.1, None)).unwrap();
    let scene = engine.scene_manager.create_active();
    scene.set_background_color(0., 0., 0.);
    let mut camera = Camera::new_perspective(45., 1.5, 0.1);
    camera.set_aa_mode(AntiAliasingMode::None);
    scene.active_camera = Some(scene.add_camera(camera));
    engine.update(0.);

    let data = std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA");
    let chain = Chain::open(std::path::Path::new(&data)).unwrap();
    let mut ui = ViewerUi::new(Arc::new(chain), size.0 as f32, size.1 as f32).unwrap();
    ui.tick_before_render(std::time::Duration::from_millis(16));
    ui.prepare_render(&engine);
    let paint = ui.publish_for_render(&[]);
    let mut readback = |paint: &mut gpu::RenderData| {
        engine
            .compose_frame()
            .unwrap()
            .add_custom_pass(HookStage::AfterPostProcess, |graph, bb| paint.wire(graph, bb, None))
            .render();
        engine.renderer.readback_pixels().unwrap()
    };
    let batched = readback(paint);
    assert_eq!(batched.len(), (size.0 * size.1 * 4) as usize);
    assert!(batched.chunks_exact(4).any(|p| p[..3] != [0, 0, 0]));
    // Distinct source clips break every run. The hardware scissors still cover
    // exactly the same pixels, since the renderer floors the left edge.
    for (i, draw) in paint.draws.iter_mut().enumerate() {
        let left = draw.clip[0].max(0.).floor();
        draw.clip[0] = left + if i % 2 == 0 { 0.25 } else { 0.75 };
    }
    let single = readback(paint);
    assert_eq!(single.len(), batched.len());
    assert_eq!(batched.iter().zip(&single).position(|(a, b)| a != b), None);
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA)"]
fn window_tick_updates_portrait_demand_and_paints_late_widget_edits() {
    let data = std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA");
    let chain = Chain::open(std::path::Path::new(&data)).unwrap();
    let mut ui = ViewerUi::new(Arc::new(chain), 960., 640.).unwrap();
    ui.script.run(r#"
        local f = CreateFrame("ScrollingMessageFrame", "WindowConsumer")
        f:SetPoint("CENTER", UIParent, "CENTER", 0, 0)
        f:SetWidth(192); f:SetHeight(64); f:SetFontObject(GameFontNormal)
        marker = f:CreateTexture(nil,"BACKGROUND"); marker:SetAllPoints(f); marker:SetTexture(1,0,0)
        face = f:CreateTexture(nil,"ARTWORK"); face:SetAllPoints(f)
    "#).unwrap();
    ui.set_render_frame_only(Some("WindowConsumer"));
    let paints = |ui: &ViewerUi, color| ui.draws.iter().any(|draw| draw.colors[0] == color);
    assert!(paints(&ui, [1., 0., 0., 1.]));

    ui.script.run(r#"
        marker:SetTexture(0,1,0)
        SetPortraitTexture(face,"targettarget")
        WindowConsumer:AddMessage("|Hitem:7073|h[Broken Fang]|h", 1,1,1)
    "#).unwrap();
    ui.tick_before_render(std::time::Duration::ZERO);
    assert_eq!(ui.portrait_requests(), ["targettarget"]);
    assert_eq!(ui.script.eval::<i64>("return WindowConsumer:GetNumChildren()").unwrap(), 1);
    assert!(paints(&ui, [1., 0., 0., 1.]));
    assert_eq!(ui.frame_work().rebuild_calls, 0);

    ui.script.run("marker:SetTexture(0,0,1); face:Hide()").unwrap();
    ui.prepare_render(&myth::prelude::Engine::default());
    assert!(ui.portrait_requests().is_empty());
    assert!(paints(&ui, [0., 0., 1., 1.]));
    assert!(!paints(&ui, [0., 1., 0., 1.]));
    assert_eq!(ui.frame_work().rebuild_calls, 1);
}

#[test]
fn filtering_a_real_tooltip_keeps_its_text_and_plate_without_hiding_other_widgets() {
    let mut script = UiScript::new().unwrap();
    script.set_screen_size(800., 600.);
    let xml = r#"<Ui>
      <Font name="TipFont" font="Fonts\FRIZQT__.TTF" virtual="true"><FontHeight><AbsValue val="14"/></FontHeight></Font>
      <GameTooltip name="OnlyTipTemplate" virtual="true"><Layers><Layer level="ARTWORK">
        <FontString name="$parentTextLeft1" inherits="TipFont"><Anchors><Anchor point="TOPLEFT"><Offset><AbsDimension x="10" y="-10"/></Offset></Anchor></Anchors></FontString>
        <FontString name="$parentTextRight1" inherits="TipFont"><Anchors><Anchor point="RIGHT" relativeTo="$parentTextLeft1" relativePoint="LEFT"/></Anchors></FontString>
      </Layer></Layers></GameTooltip>
    </Ui>"#;
    let report =
        benilla_ui::loader::load(&script, &benilla_ui::framexml::parse(xml).unwrap(), &|_| {
            None
        });
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    script
        .run(
            r#"
      local other=CreateFrame("Frame","OtherHud")
      other:SetPoint("TOPLEFT",40,-40); other:SetWidth(100); other:SetHeight(30)
      local t=other:CreateTexture(nil,"BACKGROUND"); t:SetAllPoints(other); t:SetTexture(1,0,0)
      local tip=CreateFrame("GameTooltip","OnlyTip",nil,"OnlyTipTemplate")
      tip:SetOwner(other,"ANCHOR_RIGHT"); tip:AddLine("Actual item detail",1,1,1); tip:Show()
    "#,
        )
        .unwrap();
    let requests = script.fontstrings_needing_measure();
    let measured = requests
        .iter()
        .map(|r| (r.id, 120., 14., r.key))
        .collect::<Vec<_>>();
    script.set_measured_text_unwrapped(&measured);
    script.resolve();
    let all = extract_frame_quads(&script, None);
    assert!(
        all.iter()
            .any(|quad| script.quad_owner_name(quad.target).as_deref() == Some("OtherHud"))
    );
    let tooltip = extract_frame_quads(&script, Some("OnlyTip"));
    assert!(!tooltip.is_empty());
    assert!(
        tooltip
            .iter()
            .all(|quad| script.quad_owner_name(quad.target).as_deref() == Some("OnlyTip"))
    );
    assert!(tooltip.iter().any(
        |quad| matches!(&quad.content,QuadContent::Text{text,..} if text.as_deref()==Some("Actual item detail"))
    ));
    assert!(
        script.frame_visible("OtherHud"),
        "filtering must not mutate source visibility"
    );
    assert_eq!(extract_frame_quads(&script, None).len(), all.len());
}

#[test]
fn portrait_regions_keep_the_exact_source_unit_tokens_through_layout_extract() {
    let mut script = UiScript::new().unwrap();
    script.set_screen_size(800., 600.);
    for (index, token) in menilla_assets::ui::portraits::SLOTS.iter().enumerate() {
        if *token == benilla_ui::script::LOOT_PORTRAIT_UNIT {
            continue;
        }
        script.run(&format!(r#"local f=CreateFrame("Frame","PortraitSlot{index}");f:SetPoint("TOPLEFT",0,-{index});f:SetWidth(64);f:SetHeight(64);local t=f:CreateTexture(nil,"ARTWORK");t:SetAllPoints(f);SetPortraitTexture(t,"{token}")"#)).unwrap();
    }
    script.resolve();
    let tokens: std::collections::HashSet<_> = extract_frame_quads(&script, None)
        .into_iter()
        .filter_map(|q| match q.content {
            QuadContent::Texture {
                portrait_unit: Some(token),
                circular,
                ..
            } => {
                assert!(circular);
                Some(token)
            }
            _ => None,
        })
        .collect();
    for token in menilla_assets::ui::portraits::SLOTS
        .iter()
        .filter(|&&t| t != benilla_ui::script::LOOT_PORTRAIT_UNIT)
    {
        assert!(
            tokens.contains(*token),
            "missing original portrait token {token}"
        );
    }
    assert_eq!(tokens.len(), 13);
}
