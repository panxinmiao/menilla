use super::*;

fn extract_frame_quads(script: &UiScript, frame: Option<&str>, pass: DrawPass) -> Vec<ExtractedQuad> {
    let mut quads = match pass {
        DrawPass::Input => script.extract_interaction(),
        DrawPass::Paint => script.extract(),
    };
    if let Some(frame) = frame {
        quads.retain(|quad| script.quad_owner_name(quad.target).as_deref() == Some(frame));
    }
    if pass == DrawPass::Paint {
        // Model callbacks and scrolling text get their layer keys during
        // extraction. Benilla's final UI pass paints by those keys, stably.
        quads.sort_by_key(|quad| quad.z);
    }
    quads
}

#[cfg(test)]
#[path = "frame_filter_tests.rs"]
mod frame_filter_tests;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum DrawPass {
    Input,
    Paint,
}

/// Previous paint's ordinary FontStrings in painter order. A shifted or
/// changed entry simply lays itself out again in its new position.
#[derive(Default)]
pub(super) struct FontStringPaint {
    context: Option<(source_text::FontLayoutVersion, UiScreen, f32)>,
    entries: Vec<(ExtractedQuad, Vec<Draw>)>,
}

impl<H: UiHost> StockUi<H> {
    pub(super) fn rebuild_draws(&mut self, pass: DrawPass) {
        let rebuild_started = self.frame_profile.start();
        self.frame_profile.work.rebuild_calls += u64::from(pass == DrawPass::Paint);
        self.sync_source_cvars();
        if pass == DrawPass::Paint {
            self.draws.clear();
            if self.render_frame_only.is_none() {
                self.draws.extend_from_slice(&self.world_text);
            }
            self.model_requests.clear();
            self.minimap_draws.clear();
            self.pointer_regions.clear();
            self.character_rect = None;
            self.character_pane_sizes.clear();
        }
        self.portrait_requests.clear();
        if !self.visible {
            self.frame_profile.finish(0, rebuild_started);
            return;
        }
        // Complete source model streaming before layout/extract: the load's
        // bounds derive implicit minimap-arrow rectangles in the upstream VM.
        let phase = self.frame_profile.start();
        for wanted in self.script.model_facts_wanted() {
            self.load_model(&wanted.path);
        }
        self.frame_profile.finish(1, phase);
        let phase = self.frame_profile.start();
        if self.viewer_minimap_facing {
            self.script.centre_minimap_player_arrows();
            self.script.set_minimap_player_facing(self.facing);
        }
        // Post-tick snapshot feeds can change anchors, text and status fills.
        // benilla's extract() reads cached rects; its contract requires this
        // drain after the final mutation, not only the drain inside tick().
        self.script.hosted(&mut self.host, |s| s.resolve());
        self.script
            .hosted(&mut self.host, |s| self.input.refresh(s));
        self.script.hosted(&mut self.host, |s| s.resolve()); // OnEnter/OnLeave can mutate anchors.
        if let Some(req) = self.script.editbox_advances_request() {
            let (cum, rows, pitch) =
                source_text::editbox_advances(&mut self.font_atlas.lock(), self.text_seam(), &req);
            self.script.hosted(&mut self.host, |s| {
                s.set_editbox_advances(req.id, req.key, cum, rows, pitch)
            });
        }
        let text_ui = self.script.focused_editbox_text_ui();
        self.frame_profile.finish(2, phase);
        let mut link_spans = Vec::new();
        let phase = self.frame_profile.start();
        let quads = extract_frame_quads(&self.script, self.render_frame_only.as_deref(), pass);
        self.frame_profile.finish(3, phase);
        self.frame_profile.work.extract_calls += 1;
        self.frame_profile.work.extracted_entries += quads.len() as u64;
        let phase = self.frame_profile.start();
        let screen = self.source_screen();
        let mut font_index = 0;
        if pass == DrawPass::Paint {
            let context = (self.font_atlas.layout_version(), screen, self.font_dpi);
            if self.font_paint.context.as_ref() != Some(&context) {
                self.font_paint.entries.clear();
                self.font_paint.context = Some(context);
            }
        }
        for q in quads {
            if pass == DrawPass::Paint
                && q.rect.is_some()
                && q.alpha > 0.
                && matches!(q.target, benilla_ui::order::ZTarget::Region(_))
                && matches!(&q.content, QuadContent::Text {
                    text: Some(text), link_owner: None, edit_line: false, world_seat: false, ..
                } if !text.is_empty())
                && text_ui.as_ref().is_none_or(|editor| editor.target != q.target)
            {
                let index = font_index;
                font_index += 1;
                if let Some((_, draws)) = self.font_paint.entries.get(index)
                    .filter(|(previous, _)| *previous == q)
                {
                    self.draws.extend_from_slice(draws);
                    continue;
                }
                let start = self.draws.len();
                self.convert(q.clone(), screen, pass, text_ui.as_ref(), &mut link_spans);
                let converted = &self.draws[start..];
                if let Some((entry, draws)) = self.font_paint.entries.get_mut(index) {
                    *entry = q;
                    draws.clear();
                    draws.extend_from_slice(converted);
                } else {
                    self.font_paint.entries.push((q, converted.to_vec()));
                }
            } else {
                self.convert(q, screen, pass, text_ui.as_ref(), &mut link_spans);
            }
        }
        if pass == DrawPass::Paint {
            self.font_paint.entries.truncate(font_index);
        }
        self.script.set_link_spans(link_spans);
        self.frame_profile.finish(4, phase);
        self.frame_profile.finish(0, rebuild_started);
    }
    fn convert(
        &mut self,
        q: ExtractedQuad,
        screen: UiScreen,
        pass: DrawPass,
        text_ui: Option<&benilla_ui::script::EditBoxTextUi>,
        link_spans: &mut Vec<(
            benilla_ui::widget::FrameHandle,
            benilla_ui::layout::Rect,
            String,
            String,
        )>,
    ) {
        self.frame_profile.work.convert_calls += 1;
        if let QuadContent::Movie { handle } = &q.content {
            if let Some((texture, bitmap)) = self.movie_images.picture(*handle) {
                let [width, height] = [self.size.0 as f32, self.size.1 as f32];
                let aspect = screen.aspect * 0.75;
                let top = height * (0.5 - aspect * bitmap.y_top);
                let bottom = height * (0.5 - aspect * bitmap.y_bottom);
                self.quad(
                    [0., top, width, bottom], FULL_UV, [[1.; 4]; 4], texture,
                    BlendMode::Disable, false, false, [0., 0., width, height],
                );
            }
            return;
        }
        let Some(rect) = q.rect else { return };
        if q.alpha <= 0. {
            return;
        }
        if (rect.width() <= 0. || rect.height() <= 0.)
            && !matches!(&q.content, QuadContent::Text { .. })
        {
            return;
        }
        let seam = self.size.1 as f32 / 768.;
        let stretch = screen.stretch;
        let source_r = [
            rect.left * seam,
            (768. - rect.top) * seam,
            rect.right * seam,
            (768. - rect.bottom) * seam,
        ];
        let stretched = |r: [f32; 4]| [r[0] * stretch, r[1], r[2] * stretch, r[3]];
        let r = stretched(source_r);
        if pass == DrawPass::Paint {
            if let QuadContent::ModelPane { character: true, handle, .. } = &q.content {
                if let Some(size) = Self::pane_target_size(r[2] - r[0], r[3] - r[1]) {
                    self.character_pane_sizes.insert(*handle, size);
                }
            }
        }
        let source_clip = q
            .clip
            .map(|c| {
                [
                    c.left * seam,
                    (768. - c.top) * seam,
                    c.right * seam,
                    (768. - c.bottom) * seam,
                ]
            })
            .unwrap_or([0., 0., screen.size.x, screen.size.y]);
        let clip = stretched(source_clip);
        // Only frame hit regions and model panes use the owning frame name.
        // Textures and text do not need another VM-model lookup/name clone.
        let owner = match &q.content {
            QuadContent::Frame | QuadContent::ModelPane { .. } => {
                self.script.quad_owner_name(q.target).unwrap_or_default()
            }
            _ => String::new(),
        };
        match q.content {
            QuadContent::Frame => {
                if matches!(
                    owner.as_str(),
                    "PlayerFrame"
                        | "TargetFrame"
                        | "MainMenuBar"
                        | "MinimapCluster"
                        | "CharacterFrame"
                ) || owner.starts_with("BuffButton")
                {
                    self.pointer_regions.push(egui::Rect::from_min_max(
                        egui::pos2(r[0], r[1]),
                        egui::pos2(r[2], r[3]),
                    ));
                }
            }
            QuadContent::Texture {
                path,
                color,
                gradient,
                blend,
                tex_coords,
                circular,
                portrait_unit,
                wrap,
                desaturated,
                ..
            } => {
                let texture = if let Some(unit) = portrait_unit {
                    if !self.portrait_requests.contains(&unit) {
                        self.portrait_requests.push(unit.clone());
                    }
                    if pass == DrawPass::Input {
                        return;
                    }
                    self.portrait_texture(&unit, wrap)
                } else {
                    path.as_ref()
                        .and_then(|p| {
                            if p == benilla_ui::script::nameplate::BORDER_TEXTURE {
                                let width = (source_r[2] - source_r[0]).round().max(1.) as u32;
                                let height = (source_r[3] - source_r[1]).round().max(1.) as u32;
                                self.nameplate_border_texture(p, (width, height))
                            } else {
                                self.texture_wrapped(p, wrap)
                            }
                        })
                        .or_else(|| {
                            (path.is_none() && (color.is_some() || gradient.is_some())).then_some(0)
                        })
                };
                let Some(texture) = texture else { return };
                let mut colors = gradient.unwrap_or([color.unwrap_or([1.; 4]); 4]);
                if gradient.is_some() {
                    for c in &mut colors {
                        for (v, t) in c.iter_mut().zip(color.unwrap_or([1.; 4])) {
                            *v *= t;
                        }
                    }
                }
                for c in &mut colors {
                    c[3] *= q.alpha;
                }
                let uv = match tex_coords {
                    Some(TexCoords::Corners(c)) => c,
                    Some(TexCoords::Rect([l, rr, t, b])) => [[l, t], [rr, t], [rr, b], [l, b]],
                    None => FULL_UV,
                };
                self.quad(r, uv, colors, texture, blend, circular, desaturated, clip);
            }
            QuadContent::Text {
                text: Some(text),
                color,
                font,
                font_height,
                text_height,
                justify_h,
                justify_v,
                shadow,
                outline,
                monochrome,
                spacing,
                alpha_gradient,
                world_seat,
                edit_line,
                non_space_wrap,
                max_lines,
                link_owner,
            } => {
                let dpi = self.font_dpi;
                let text_rect = source_text::Rect::new(
                    source_r[0] / dpi,
                    source_r[1] / dpi,
                    source_r[2] / dpi,
                    source_r[3] / dpi,
                );
                let text_clip = source_text::Rect::new(
                    source_clip[0] / dpi,
                    source_clip[1] / dpi,
                    source_clip[2] / dpi,
                    source_clip[3] / dpi,
                );
                let text_seam = self.text_seam();
                let style = source_text::extract::TextStyle {
                    color,
                    font,
                    font_height,
                    text_height,
                    justify_h,
                    justify_v,
                    shadow,
                    outline,
                    monochrome,
                    spacing,
                    alpha_gradient,
                    world_seat,
                    edit_line,
                    non_space_wrap,
                    max_lines,
                    link_owner,
                };
                let host = source_text::extract::TextHost {
                    z: q.z,
                    alpha: q.alpha,
                    target: q.target,
                    rect: text_rect,
                    clip: Some(text_clip),
                    ebox: text_ui,
                    screen_h: self.size.1 as f32 / dpi,
                    scale: text_seam,
                    font_scale: q.scale,
                    caret_pinned: false,
                };
                if pass == DrawPass::Input {
                    source_text::extract::collect_links(
                        &mut self.font_atlas,
                        &text,
                        style,
                        host,
                        link_spans,
                    );
                    return;
                }
                let mut glyphs = Vec::new();
                source_text::extract::emit(
                    &mut self.font_atlas,
                    &text,
                    style,
                    host,
                    &mut glyphs,
                    link_spans,
                );
                for glyph in glyphs {
                    let p = glyph.rect;
                    let c = glyph.clip.unwrap_or(text_clip);
                    self.quad(
                        [
                            p.min.x * dpi * stretch,
                            p.min.y * dpi,
                            p.max.x * dpi * stretch,
                            p.max.y * dpi,
                        ],
                        glyph.uv.corners,
                        [glyph.color; 4],
                        if glyph.texture.is_some() {
                            FONT_ATLAS_TEXTURE
                        } else {
                            0
                        },
                        glyph.blend,
                        false,
                        false,
                        [
                            c.min.x * dpi * stretch,
                            c.min.y * dpi,
                            c.max.x * dpi * stretch,
                            c.max.y * dpi,
                        ],
                    );
                }
            }
            QuadContent::Minimap { .. } => {
                let first = self.draws.len();
                self.minimap(source_r, source_clip, q.alpha);
                for draw in &mut self.draws[first..] {
                    for corner in &mut draw.corners {
                        corner[0] *= stretch;
                    }
                    draw.clip[0] *= stretch;
                    draw.clip[2] *= stretch;
                    if let Some(circle) = &mut draw.circle_rect {
                        circle[0] *= stretch;
                        circle[2] *= stretch;
                    }
                }
            }
            QuadContent::ModelPane { handle, .. }
                if self.glue
                    && self.external_glue_scene
                    && self.script.glue_pane(handle).is_some() =>
            {
                if pass == DrawPass::Input {
                    return;
                }
                if self.paint.has_view(menilla_assets::ui::GLUE_SCENE_TEXTURE)
                    && self.script.glue_scene().is_some_and(|p| p.handle == handle)
                {
                    // The source viewport rounds and clamps the pane to the window.
                    // This retained target contains precisely that viewport, not a
                    // fitted character portrait or a substitute background quad.
                    let rect = [
                        r[0].max(0.),
                        r[1].max(0.),
                        r[2].min(self.size.0 as f32),
                        r[3].min(self.size.1 as f32),
                    ];
                    self.quad(
                        rect,
                        FULL_UV,
                        [[1., 1., 1., q.alpha]; 4],
                        menilla_assets::ui::GLUE_SCENE_TEXTURE,
                        BlendMode::Blend,
                        false,
                        false,
                        clip,
                    );
                }
            }
            QuadContent::ModelPane { model, .. }
                if owner == "CharacterModelFrame"
                    || (model.is_none()
                        && (owner == "InspectModelFrame"
                            || menilla_assets::ui::ServicePreview::for_frame(&owner).is_some())) =>
            {
                if pass == DrawPass::Input {
                    return;
                }
                let retained_doll = owner == "CharacterModelFrame"
                    && self.paint.has_view(CHARACTER_PREVIEW_TEXTURE);
                let (texture, ready, reserved) = if owner == "CharacterModelFrame" {
                    self.character_rect = Some(egui::Rect::from_min_max(
                        egui::pos2(r[0], r[1]),
                        egui::pos2(r[2], r[3]),
                    ));
                    (
                        CHARACTER_PREVIEW_TEXTURE,
                        retained_doll || self.render.has_character_preview(),
                        self.character_reserved_fraction,
                    )
                } else if let Some(pane) = menilla_assets::ui::ServicePreview::for_frame(&owner) {
                    (pane.texture(), self.paint.has_view(pane.texture()), 0.0)
                } else {
                    (
                        menilla_assets::ui::INSPECT_PREVIEW_TEXTURE,
                        self.paint.has_view(menilla_assets::ui::INSPECT_PREVIEW_TEXTURE),
                        0.0,
                    )
                };
                if ready {
                    let (mut preview, uv) = if owner == "PetStableModel" {
                        (source_r, FULL_UV)
                    } else if retained_doll {
                        (character_preview_rect(source_r, reserved), FULL_UV)
                    } else {
                        (
                            character_preview_rect(source_r, reserved),
                            [
                                [preview::CHARACTER_U_MIN, 0.],
                                [preview::CHARACTER_U_MAX, 0.],
                                [preview::CHARACTER_U_MAX, 1.],
                                [preview::CHARACTER_U_MIN, 1.],
                            ],
                        )
                    };
                    preview[0] *= stretch;
                    preview[2] *= stretch;
                    // Insert at the model's original position in the FrameXML
                    // draw list. Its child controls and later tooltip strata
                    // consequently remain above the live model.
                    self.quad(
                        preview,
                        uv,
                        [[1., 1., 1., q.alpha]; 4],
                        texture,
                        BlendMode::Blend,
                        false,
                        false,
                        [
                            clip[0].max(r[0]),
                            clip[1].max(r[1]),
                            clip[2].min(r[2]),
                            clip[3].min(r[3]),
                        ],
                    );
                }
            }
            QuadContent::ModelPane { handle, model: None, .. } => {
                if let Some(texture) = self.dressup_texture(handle) {
                    self.quad(
                        r, FULL_UV, [[1., 1., 1., q.alpha]; 4], texture,
                        BlendMode::Blend, false, false, clip,
                    );
                }
            }
            QuadContent::ModelPane {
                handle,
                model: Some(model),
                facing,
                model_scale,
                position,
                own_alpha,
                camera,
                light,
                fog,
                ..
            } => {
                // The shipped HUD file uses the default unlit orthographic pane. A future
                // camera/custom light requires its actual source scene, never a guessed rig.
                if camera.is_some() || light.enabled || fog.is_some() {
                    let key = format!("model scene {model}");
                    if self.missing.insert(key) {
                        self.errors.push(format!("UI model {model}: perspective/custom light/fog requires a source scene renderer"));
                    }
                    return;
                }
                let Some(asset) = self.load_model(&model) else {
                    return;
                };
                // Hover scripts can request a new model after the streaming drain.
                // Its file facts are visible to subsequent scripts this frame.
                if pass == DrawPass::Input {
                    return;
                }
                let size = [
                    (source_r[2] - source_r[0]).round().max(1.) as u32,
                    (source_r[3] - source_r[1]).round().max(1.) as u32,
                ];
                if size.iter().any(|&n| n > 2048) || self.model_requests.len() >= 512 {
                    return;
                }
                let slot = self.model_requests.len();
                let aspect = screen.aspect;
                self.model_requests.push(source_models::Request {
                    model: asset,
                    handle,
                    size,
                    px_per_unit: 1280. * model_scale * q.scale * seam,
                    pos_px_per_unit: 768. * (aspect * aspect + 1.).sqrt() * q.scale * seam,
                    position: myth::math::Vec3::new(position.0, position.1, position.2),
                    facing,
                });
                self.quad(
                    r,
                    FULL_UV,
                    [[1., 1., 1., own_alpha]; 4],
                    source_models::TEXTURE_BASE + slot,
                    BlendMode::Blend,
                    false,
                    false,
                    clip,
                );
            }
            _ => {}
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn quad(
        &mut self,
        r: [f32; 4],
        uv: [[f32; 2]; 4],
        colors: [[f32; 4]; 4],
        texture: usize,
        blend: BlendMode,
        circular: bool,
        desaturated: bool,
        clip: [f32; 4],
    ) {
        if r[0] >= clip[2] || r[2] <= clip[0] || r[1] >= clip[3] || r[3] <= clip[1] {
            return;
        }
        self.draws.push(Draw {
            corners: [[r[0], r[1]], [r[2], r[1]], [r[2], r[3]], [r[0], r[3]]],
            uv,
            colors,
            texture,
            blend,
            circular,
            desaturated,
            clip,
            circle_rect: None,
        });
    }

    pub fn minimap(&mut self, r: [f32; 4], clip: [f32; 4], alpha: f32) {
        if self.minimap_mask_texture().is_none() {
            return;
        }
        let world = minimap::wow_position(self.map_origin, self.player);
        let map = minimap::grid(world);
        let radius = self.script.minimap_radius_yd().max(1.);
        let side = (r[2] - r[0]).min(r[3] - r[1]);
        if side <= 0. {
            return;
        }
        let pixels = side / (radius * 2.);
        let tile_pixels = pixels * minimap::TILE_YARDS;
        let cx = (r[0] + r[2]) * 0.5;
        let cy = (r[1] + r[3]) * 0.5;
        if self.minimap_interior.inside() {
            // Source 256² composite, 1.5-radius target and middle two-thirds blit.
            // Portal selection/room ordering happens before texture resolution.
            for tile in self.minimap_interior.tiles(self.minimap_feet, radius) {
                if !self.minimap_tiles.contains_key(&tile.key) {
                    let path = self
                        .minimap_catalog
                        .get(&tile.key)
                        .map(|hash| format!("textures\\Minimap\\{hash}"));
                    let id = path.and_then(|path| self.texture(&path));
                    self.minimap_tiles.insert(tile.key.clone(), id);
                }
                if let Some(texture) = self.minimap_tiles[&tile.key] {
                    self.minimap_draws.push(Draw {
                        corners: tile.corners,
                        uv: FULL_UV,
                        colors: [[1.; 4]; 4],
                        texture,
                        blend: BlendMode::AlphaKey,
                        circular: false,
                        desaturated: false,
                        clip: [0., 0., 256., 256.],
                        circle_rect: None,
                    });
                }
            }
            self.quad(
                r,
                [
                    [1. / 6., 1. / 6.],
                    [5. / 6., 1. / 6.],
                    [5. / 6., 5. / 6.],
                    [1. / 6., 5. / 6.],
                ],
                [[1., 1., 1., alpha]; 4],
                MINIMAP_COMPOSITE_TEXTURE,
                BlendMode::Blend,
                true,
                false,
                clip,
            );
            if let Some(draw) = self.draws.last_mut() {
                draw.circle_rect = Some(r);
            }
        } else {
            for (x, y) in minimap::tiles(world, radius) {
                let key = minimap::outdoor_key(&self.minimap_directory, x, y);
                if !self.minimap_tiles.contains_key(&key) {
                    let path = self
                        .minimap_catalog
                        .get(&key)
                        .map(|file| format!("textures\\Minimap\\{file}"));
                    let id = path.and_then(|path| self.texture(&path));
                    self.minimap_tiles.insert(key.clone(), id);
                }
                let Some(id) = self.minimap_tiles[&key] else {
                    continue;
                };
                let l = cx + (x as f32 - map[0]) * tile_pixels;
                let t = cy + (y as f32 - map[1]) * tile_pixels;
                // Crop each tile to the circle's bounding square; circle UVs are
                // evaluated against the whole minimap, independent of tile seams.
                let rr = [
                    l.max(r[0]),
                    t.max(r[1]),
                    (l + tile_pixels).min(r[2]),
                    (t + tile_pixels).min(r[3]),
                ];
                if rr[0] >= rr[2] || rr[1] >= rr[3] {
                    continue;
                }
                let uv = [
                    [(rr[0] - l) / tile_pixels, (rr[1] - t) / tile_pixels],
                    [(rr[2] - l) / tile_pixels, (rr[1] - t) / tile_pixels],
                    [(rr[2] - l) / tile_pixels, (rr[3] - t) / tile_pixels],
                    [(rr[0] - l) / tile_pixels, (rr[3] - t) / tile_pixels],
                ];
                self.quad(
                    rr,
                    uv,
                    [[1., 1., 1., alpha]; 4],
                    id,
                    BlendMode::Blend,
                    false,
                    false,
                    clip,
                );
                if let Some(draw) = self.draws.last_mut() {
                    draw.circular = true;
                    draw.circle_rect = Some(r);
                }
            }
        }
        // Benilla snaps only the blip layer's pan origin to a half-pixel grid.
        let step = 0.5 * self.font_dpi / pixels;
        let [wx, wy] = world.map(|v| (v / step).round() * step);
        let blip = |ui: &mut Self,
                    [x, y]: [f32; 2],
                    cell: u32,
                    grid: u32,
                    size: f32,
                    mut color: [f32; 4],
                    texture| {
            let (dx, dy) = (x - wx, y - wy);
            if (dx * dx + dy * dy).sqrt() / radius > 0.8 {
                return;
            }
            let (x, y) = (cx - dy * pixels, cy - dx * pixels);
            let half = side * size / (2. * 140.8);
            let uv_step = 1. / grid as f32;
            let (u, v) = (
                (cell % grid) as f32 * uv_step,
                (cell / grid) as f32 * uv_step,
            );
            color[3] *= alpha;
            ui.quad(
                [x - half, y - half, x + half, y + half],
                [
                    [u, v],
                    [u + uv_step, v],
                    [u + uv_step, v + uv_step],
                    [u, v + uv_step],
                ],
                [color; 4],
                texture,
                BlendMode::Blend,
                false,
                false,
                clip,
            );
        };
        use benilla_ui::widget::MinimapArtSlot;
        if !self.map_markers.is_empty() {
            if let Some(texture) = self.minimap_art_texture(MinimapArtSlot::Icons) {
                for i in 0..self.map_markers.len() {
                    let (position, cell, color) = self.map_markers[i];
                    if cell < 64 {
                        blip(
                            self,
                            minimap::wow_position(self.map_origin, position),
                            cell,
                            8,
                            16.,
                            color,
                            texture,
                        );
                    }
                }
            }
        }
        if self.minimap_group_points.iter().any(Option::is_some) {
            if let Some(texture) = self.minimap_art_texture(MinimapArtSlot::Blips) {
                for position in self.minimap_group_points.into_iter().flatten() {
                    blip(self, position, 4, 4, 8. * 1.3, [1.; 4], texture);
                }
            }
        }
        // The arrow is the source Minimap ctor's actual Model child, extracted
        // one level above this hole. Its M2 follows the shared file-pane backend.
    }
}

pub fn character_preview_rect(pane: [f32; 4], reserved_fraction: f32) -> [f32; 4] {
    let width = (pane[2] - pane[0]).max(0.);
    let height = (pane[3] - pane[1]).max(0.) * (1. - reserved_fraction.clamp(0., 1.));
    let scale = (width / 512.).min(height / 640.);
    let w = 512. * scale;
    let h = 640. * scale;
    let left = pane[0] + (width - w) * 0.5;
    let top = pane[1] + (height - h) * 0.5;
    [left, top, left + w, top + h]
}
