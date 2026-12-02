use super::*;

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and stock PaperDollFrame"]
fn a_file_replacing_the_stock_character_copy_releases_its_reserved_view() {
    let data = std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA");
    let chain = Arc::new(Chain::open(std::path::Path::new(&data)).unwrap());
    let mut ui = ViewerUi::new(chain, 960., 640.).unwrap();
    ui.script
        .run(r#"
            ShowUIPanel(CharacterFrame)
            CharacterFrame_ShowSubFrame("PaperDollFrame")
        "#)
        .unwrap();
    ui.script.resolve();
    ui.rebuild();
    assert!(ui.character_rect.is_some());

    ui.script
        .run(r#"CharacterModelFrame:SetModel("Interface\\Minimap\\MinimapArrow.mdx")"#)
        .unwrap();
    ui.rebuild();
    let frame = ui.script.frame_handle("CharacterModelFrame").unwrap();
    assert!(ui.script.extract().iter().any(|q| matches!(&q.content,
        QuadContent::ModelPane { handle, model: Some(path), .. }
            if *handle == frame && path == r"Interface\Minimap\MinimapArrow.mdx"
    )));
    assert!(
        ui.character_rect.is_none(),
        "a file must release the old paper-doll view"
    );
    assert!(!ui.draws.iter().any(|draw| draw.texture == CHARACTER_PREVIEW_TEXTURE));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "requires installed stock FrameXML and fonts (MYTH_WOW_DATA), and a headless GPU"]
fn input_text_keeps_links_atlas_and_painted_pixels() {
    use myth::prelude::{Camera, Engine};
    use myth::renderer::graph::core::HookStage;
    use myth::resources::AntiAliasingMode;

    let data = std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA");
    let chain = Arc::new(Chain::open(std::path::Path::new(&data)).unwrap());
    let mut ui = ViewerUi::new(chain.clone(), 960., 640.).unwrap();
    ui.script
        .run(
            r#"
        local f = CreateFrame("ScrollingMessageFrame", "TextInputProbe", UIParent)
        f:SetWidth(128); f:SetHeight(160); f:SetPoint("CENTER", UIParent, "CENTER", 0, 0)
        f:SetFrameStrata("TOOLTIP"); f:SetFontObject(GameFontNormal)
        f:SetScript("OnHyperlinkClick", function() TextInputHit = {arg1, arg2, arg3} end)
    "#,
        )
        .unwrap();
    ui.script.resolve();
    ui.script.run(r#"
        TextInputProbe:AddMessage("ordinary text without a link")
        TextInputProbe:AddMessage("||Hescaped and |Hunterminated")
        TextInputProbe:AddMessage("|Hitem:7073|h[Broken |cffff2244Fang|r with a long wrapped hyperlink label for the chat message]|h")
        TextInputProbe:AddMessage("|Hitem:42|h[Next item]|h")
    "#).unwrap();
    ui.tick_before_render(std::time::Duration::ZERO);
    // The source host supplies each chat band's measured row count before extraction.
    let seam = ui.text_seam();
    let rows: Vec<_> = ui.script.message_lines_needing_measure().into_iter()
        .filter(|r| r.text.starts_with("|Hitem:7073"))
        .map(|r| {
            let spec = source_text::FontSpec {
                path: r.font.as_deref(),
                height: source_text::drawn_px(r.height, None, seam * r.scale),
                outline: r.outline,
                monochrome: false,
                spacing: 0.,
                shadow_x: r.shadow_x * seam * r.scale,
                alpha_gradient: None,
                non_space_wrap: false,
                max_lines: 0,
            };
            let (starts, _) = source_text::line_rows(
                &mut ui.font_atlas.lock(), &r.text, r.wrap_width * seam, spec,
            );
            (r.frame, r.index, u16::try_from(starts.len()).unwrap(), r.key)
        }).collect();
    assert!(rows.iter().any(|row| row.2 > 1));
    ui.script.set_message_line_rows(&rows);
    let entries = ui.script.extract();
    let editbox = ui.script.focused_editbox_text_ui();
    let screen = ui.source_screen();
    let mut engine = Engine::default();
    pollster::block_on(engine.init_headless(960, 640, None)).unwrap();
    let scene = engine.scene_manager.create_active();
    scene.set_background_color(0., 0., 0.);
    let mut camera = Camera::new_perspective(45., 1.5, 0.1);
    camera.set_aa_mode(AntiAliasingMode::None);
    scene.active_camera = Some(scene.add_camera(camera));
    engine.update(0.);
    #[derive(Debug, Default)]
    struct InputWork {
        texts: usize,
        no_marker: usize,
        paint_layouts: usize,
        texts_with_hits: usize,
        clipped_glyph_quads: usize,
    }
    let mut sample = |input: DrawPass| {
        // Both passes start from a cold sheet and the same resolved source quads.
        ui.font_atlas = source_text::load_chain(chain.clone()).unwrap();
        ui.font_atlas.begin_frame(ui.font_dpi);
        ui.draws.clear();
        let mut spans = Vec::new();
        let mut work = InputWork::default();
        let mut stock = [0; 3];
        for entry in &entries {
            if let QuadContent::Text {
                text: Some(text),
                link_owner: Some(_),
                shadow,
                ..
            } = &entry.content
            {
                work.texts += 1;
                work.no_marker += usize::from(!text.contains("|H"));
                if input == DrawPass::Paint && entry.rect.is_some() && entry.alpha > 0. {
                    work.paint_layouts += 1 + usize::from(shadow.is_some());
                }
                let before = ui.draws.len();
                let hits = spans.len();
                ui.convert(entry.clone(), screen, input, editbox.as_ref(), &mut spans);
                work.texts_with_hits += usize::from(hits != spans.len());
                if ui.script.quad_owner_name(entry.target).as_deref() != Some("TextInputProbe") {
                    stock[0] += 1;
                    stock[1] += usize::from(!text.contains("|H"));
                    stock[2] += ui.draws.len() - before;
                }
            }
        }
        work.clipped_glyph_quads = ui.draws.len();
        ui.draws.clear();
        let mut painted_spans = Vec::new();
        for entry in &entries {
            if matches!(entry.content, QuadContent::Text { .. }) {
                ui.convert(
                    entry.clone(),
                    screen,
                    DrawPass::Paint,
                    editbox.as_ref(),
                    &mut painted_spans,
                );
            }
        }
        assert_eq!(spans, painted_spans);
        let draws = ui
            .draws
            .iter()
            .map(|q| (q.corners, q.uv, q.colors, q.clip, q.texture, q.blend))
            .collect::<Vec<_>>();
        let (_, uploads) = ui.font_atlas.take_uploads();
        let atlas: Vec<_> = uploads
            .iter()
            .map(|u| (u.x, u.y, u.w, u.h, u.rgba.clone()))
            .collect();
        let mut publisher = gpu::UiPaintPublisher::default();
        let paint = publisher.capture(&ui.draws, &[], &ui.textures, None, uploads);
        let mut render = gpu::RenderData::default();
        let _ = render.install_paint(paint);
        engine
            .compose_frame()
            .unwrap()
            .add_custom_pass(HookStage::AfterPostProcess, |graph, bb| {
                render.wire(graph, bb, None)
            })
            .render();
        let pixels = engine.renderer.readback_pixels().unwrap();
        (
            work,
            stock,
            spans,
            draws,
            atlas,
            pixels,
        )
    };
    // The previous input conversion painted into a discarded temporary list.
    let (old, old_stock, old_spans, old_draws, old_atlas, old_pixels) = sample(DrawPass::Paint);
    let (new, stock, spans, draws, atlas, pixels) = sample(DrawPass::Input);
    assert!(old.texts >= 4 && old.no_marker > 0 && old.clipped_glyph_quads > 0);
    assert_eq!(new.texts, old.texts);
    assert_eq!(new.texts_with_hits, old.texts_with_hits);
    assert_eq!(new.clipped_glyph_quads, 0);
    assert_eq!(stock, [old_stock[0], old_stock[1], 0]);
    assert!(spans.iter().any(|s| s.2 == "item:42"));
    assert!(spans.iter().filter(|s| s.2 == "item:7073").count() >= 2, "{spans:?}");
    assert_eq!(spans, old_spans);
    assert_eq!(draws, old_draws);
    assert!(atlas.len() > 1 && atlas == old_atlas);
    assert!(pixels.chunks_exact(4).any(|p| p[..3] != [0, 0, 0]));
    assert_eq!(pixels.len(), 960 * 640 * 4);
    assert_eq!(pixels.len(), old_pixels.len());
    assert_eq!(
        pixels.iter().zip(&old_pixels).position(|(a, b)| a != b),
        None
    );
    eprintln!(
        "Input text work {old:?} -> {new:?}; {} spans, {} paint quads, {} atlas cells. Stock HUD excluding injected messages [texts, no marker, clipped glyph quads]: {old_stock:?}",
        spans.len(),
        draws.len(),
        atlas.len()
    );
    let rect = spans.iter().find(|s| s.2 == "item:42").unwrap().1;
    let (x, y) = (
        (rect.left + rect.right) * 0.5,
        (rect.bottom + rect.top) * 0.5,
    );
    ui.script.set_link_spans(spans);
    ui.script.mouse_move(x, y);
    ui.script.mouse_button(x, y, "LeftButton", true);
    ui.script.mouse_button(x, y, "LeftButton", false);
    assert_eq!(
        ui.script
            .eval::<(String, String, String)>("return unpack(TextInputHit)")
            .unwrap(),
        (
            "item:42".into(),
            "|Hitem:42|h[Next item]|h".into(),
            "LeftButton".into()
        )
    );
}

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

    let redraw = |ui: &mut ViewerUi| {
        let before = ui.frame_work();
        ui.rebuild();
        let after = ui.frame_work();
        ((after.extracted_entries - before.extracted_entries)
            - (after.convert_calls - before.convert_calls)) as usize
    };
    let stock = redraw(&mut ui);
    let quads: usize = ui.font_paint.entries.iter().map(|(_, draws)| draws.len()).sum();
    let chars: usize = ui.font_paint.entries.iter().filter_map(|(entry, _)| {
        match &entry.content {
            QuadContent::Text { text: Some(s), .. } => Some(s.chars().count()),
            _ => None,
        }
    }).sum();
    assert_eq!(stock, ui.font_paint.entries.len());
    assert!(stock > 0 && quads > 0);
    assert!(readback(ui.publish_for_render(&[])) == batched);
    eprintln!("Unchanged stock HUD reused {stock} ordinary FontStrings ({chars} source characters, {quads} glyph quads)");

    ui.script.run(r#"
        HudLabel = UIParent:CreateFontString(nil, "OVERLAY", "GameFontNormal")
        HudLabel:SetPoint("CENTER", UIParent, "CENTER", 0, 64)
        HudLabel:SetWidth(164); HudLabel:SetHeight(32); HudLabel:SetText("First")
    "#).unwrap();
    ui.rebuild();
    let first = readback(ui.publish_for_render(&[]));
    assert!(first != batched);
    ui.script.run("HudLabel:SetText('Second'); HudLabel:SetTextColor(0,1,0)").unwrap();
    let reused = redraw(&mut ui);
    assert_eq!(reused + 1, ui.font_paint.entries.len());
    let edited = readback(ui.publish_for_render(&[]));
    assert!(edited != first);
    ui.font_paint.entries.clear();
    assert_eq!(redraw(&mut ui), 0);
    assert!(readback(ui.publish_for_render(&[])) == edited);

    ui.set_window_scale(1.25);
    assert_eq!(redraw(&mut ui), 0);
    let replacement = source_text::load_chain(ui.chain.clone()).unwrap();
    assert_eq!(replacement.generation, ui.font_atlas.generation);
    ui.font_atlas = replacement;
    ui.font_atlas.begin_frame(ui.font_dpi);
    ui.seat_source_measurer();
    assert_eq!(redraw(&mut ui), 0);
}

#[test]
#[ignore = "requires installed MPQs (MYTH_WOW_DATA)"]
fn window_tick_updates_portrait_demand_and_paints_late_widget_edits() {
    let data = std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA");
    let chain = Chain::open(std::path::Path::new(&data)).unwrap();
    let mut ui = ViewerUi::new(Arc::new(chain), 960., 640.).unwrap();
    let stock = check_interaction_projection(&ui.script);
    eprintln!("Installed FrameXML entries: paint {}, interaction {}", stock.0, stock.1.len());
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

fn check_interaction_projection(script: &UiScript) -> (usize, Vec<ExtractedQuad>) {
    let projected = script.extract_interaction();
    let full = script.extract();
    let total = full.len();
    let expected: Vec<_> = full.into_iter().filter(|q| matches!(q.content,
        QuadContent::Texture { portrait_unit: Some(_), .. }
            | QuadContent::Text { link_owner: Some(_), .. }
            | QuadContent::ModelPane { model: Some(_), .. }
    )).collect();
    assert_eq!(projected, expected);
    (total, projected)
}

#[test]
fn interaction_preserves_texture_sort_keys_scroll_clips_and_link_lines() {
    let mut script = UiScript::new().unwrap();
    script.set_screen_size(800., 600.);
    script.run(r#"
        local s = CreateFrame("ScrollFrame", "InputScroll")
        s:SetPoint("CENTER", 0, 0); s:SetWidth(200); s:SetHeight(100)
        local f = CreateFrame("Frame", "InputChild", s)
        f:SetWidth(200); f:SetHeight(200); s:SetScrollChild(f)
        local first = f:CreateTexture(nil, "ARTWORK"); first:SetAllPoints(f)
        for i = 1, 3 do
            local art = f:CreateTexture(nil, "ARTWORK"); art:SetAllPoints(f); art:SetTexture(1,0,0)
        end
        local second = f:CreateTexture(nil, "ARTWORK"); second:SetAllPoints(f)
        SetPortraitTexture(second, "target"); SetPortraitTexture(first, "player")
        local h = CreateFrame("SimpleHTML", "InputHTML")
        h:SetPoint("CENTER", 0, 0); h:SetWidth(100); h:SetHeight(50); h:SetFont("Fonts\\FRIZQT__.TTF", 12)
        h:SetText('<html><body><p><a href="item:42">thing</a></p></body></html>')
        local m = CreateFrame("ScrollingMessageFrame", "InputMessages")
        m:SetPoint("CENTER", 0, 0); m:SetWidth(300); m:SetHeight(64)
        m:SetFont("Fonts\\FRIZQT__.TTF", 12); m:AddMessage("|Hitem:9|h[nine]|h")
        local pane = CreateFrame("Model", "InputModel")
        pane:SetPoint("CENTER", 0, 0); pane:SetWidth(80); pane:SetHeight(40)
        pane:SetModel("Interface\\Minimap\\MinimapArrow.mdx")
    "#).unwrap();
    script.resolve();
    let (_, projected) = check_interaction_projection(&script);
    let portraits: Vec<_> = projected.iter().filter_map(|q| match &q.content {
        QuadContent::Texture { portrait_unit: Some(unit), .. } => {
            assert!(q.clip.is_some());
            Some(unit.as_str())
        }
        _ => None,
    }).collect();
    assert_eq!(portraits, ["target", "player"]);
    for name in ["InputHTML", "InputMessages", "InputModel"] {
        assert!(projected.iter().any(|q| script.quad_owner_name(q.target).as_deref() == Some(name)), "{name}");
    }
    script.run("InputChild:DisableDrawLayer('ARTWORK'); InputHTML:Hide(); InputMessages:Hide(); InputModel:Hide()").unwrap();
    script.resolve();
    assert!(check_interaction_projection(&script).1.is_empty());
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
    let all = extract_frame_quads(&script, None, DrawPass::Paint);
    assert!(
        all.iter()
            .any(|quad| script.quad_owner_name(quad.target).as_deref() == Some("OtherHud"))
    );
    let tooltip = extract_frame_quads(&script, Some("OnlyTip"), DrawPass::Paint);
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
    assert_eq!(extract_frame_quads(&script, None, DrawPass::Paint).len(), all.len());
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
    let tokens: std::collections::HashSet<_> = extract_frame_quads(&script, None, DrawPass::Paint)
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
