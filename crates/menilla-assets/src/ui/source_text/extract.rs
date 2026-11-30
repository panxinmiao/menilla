//! The Text arm: one `QuadContent::Text` quad (a region FontString, a message-frame line or the
//! focused editbox's text) into glyph [`UiQuad`]s, with the editbox's selection and caret, the
//! ellipsis, the drop shadow and the hyperlink spans.

use crate::ui::source_text::Rect;
use log::info;

use benilla_ui::order::ZTarget;
use benilla_ui::script::{EditBoxTextUi, JustifyH, JustifyV, Outline, TextShadow};
use benilla_ui::widget::FrameHandle;

use crate::ui::source_text::{layout_text_quads, TextSeat, UiFontAtlas};
use crate::ui::source_text::{UiQuad, UvRect};

/// `WOW_TEXT_PROBE=1`: log each Text quad's drawn string, font and ink rows; read once.
static TEXT_PROBE: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var("WOW_TEXT_PROBE").as_deref() == Ok("1"));

/// The `QuadContent::Text` payload minus the text: the region's resolved style.
pub struct TextStyle {
    pub color: Option<[f32; 4]>,
    pub justify_h: JustifyH,
    pub justify_v: JustifyV,
    pub font: Option<String>,
    pub font_height: Option<f32>,
    pub text_height: Option<f32>,
    pub shadow: Option<TextShadow>,
    pub outline: Outline,
    pub monochrome: bool,
    /// The gap between lines, frame-local, scaled like the font height.
    pub spacing: f32,
    pub alpha_gradient: Option<(f32, f32)>,
    /// The V-plate's name and level, seated on the plate's device-snapped overlay, not the UI grid.
    pub world_seat: bool,
    /// A single-line EditBox's window: one unwrapped line, cut at the rect, never ellipsized.
    pub edit_line: bool,
    /// `nonspacewrap`: what a force-broken line leaves to the next, and where the fit stops.
    pub non_space_wrap: bool,
    /// `maxLines`: the ellipsis cuts the text to this many lines, 0 for the rect's height.
    pub max_lines: u32,
    /// The text frame whose link buttons this text's spans take, a scrolling message line's or a
    /// SimpleHTML block's.
    pub link_owner: Option<FrameHandle>,
}

/// The extraction loop's context for one Text quad.
pub struct TextHost<'a> {
    pub z: u128,
    pub alpha: f32,
    pub target: ZTarget,
    pub rect: Rect,
    pub clip: Option<Rect>,
    /// The focused editbox's text UI, unfiltered: [`emit`] matches it to this quad by `target`.
    /// Its caret and selection are measured from the text region's start, the window's.
    pub ebox: Option<&'a EditBoxTextUi>,
    pub screen_h: f32,
    /// The seam scale `windowH/768`, for the root-unit inputs; rects arrive in px.
    pub scale: f32,
    /// The frame's effective scale, already in the rect: glyph size and shadow offset ride it, as
    /// the 1.12 client's text rides `SetScale` and the UI scale; the editbox x-offsets arrive in
    /// root units.
    pub font_scale: f32,
    /// Captures pin the caret on for deterministic pixels; live, the engine's blink decides.
    pub caret_pinned: bool,
}

/// Rasterize one Text quad into `out`, and the hyperlink spans of a text that has a link owner
/// into `link_spans`. Glyph quads take the region's `z` ([`layout_text_quads`]).
pub fn emit(
    atlas: &mut UiFontAtlas,
    text: &str,
    style: TextStyle,
    host: TextHost<'_>,
    out: &mut Vec<UiQuad>,
    link_spans: &mut Vec<(FrameHandle, benilla_ui::layout::Rect, String, String)>,
) {
    extract::<true>(atlas, text, style, host, out, link_spans);
}

/// The input pass consumes link rectangles. Keep the normal atlas allocation order
/// so paint sees the same UVs and the same glyphs even when a sheet fills.
pub fn collect_links(
    atlas: &mut UiFontAtlas,
    text: &str,
    style: TextStyle,
    host: TextHost<'_>,
    link_spans: &mut Vec<(FrameHandle, benilla_ui::layout::Rect, String, String)>,
) {
    if style.link_owner.is_some() {
        extract::<false>(atlas, text, style, host, &mut Vec::new(), link_spans);
    }
}

fn extract<const PAINT: bool>(
    atlas: &mut UiFontAtlas,
    text: &str,
    style: TextStyle,
    host: TextHost<'_>,
    out: &mut Vec<UiQuad>,
    link_spans: &mut Vec<(FrameHandle, benilla_ui::layout::Rect, String, String)>,
) {
    let base_color = style.color.unwrap_or([1.0, 1.0, 1.0, 1.0]);
    // The block's top snaps to the UI grid, except on a world overlay, which has its own seat.
    let seat = if style.world_seat {
        TextSeat::Exact
    } else {
        TextSeat::UiGrid
    };
    let spec = crate::ui::source_text::FontSpec {
        path: style.font.as_deref(),
        // One-to-one text caps at 32 frame units, then scales; a `SetTextHeight` size is uncapped.
        height: crate::ui::source_text::drawn_px(
            style.font_height,
            style.text_height,
            host.scale * host.font_scale,
        ),
        outline: style.outline,
        monochrome: style.monochrome,
        spacing: style.spacing * host.scale * host.font_scale,
        // A set shadow seeds each row's pen at its drawn offset (`0x5cddb1`, `0x7726a4`).
        shadow_x: style
            .shadow
            .map_or(0.0, |sh| sh.offset[0] * host.scale * host.font_scale),
        alpha_gradient: style.alpha_gradient,
        non_space_wrap: style.non_space_wrap,
        max_lines: style.max_lines,
    };
    // A single-line editbox's region holds its window (`0x77d858`), drawn from the line origin,
    // unwrapped and cut at the box edge, focused or not; the focused box's selection goes behind
    // and its caret after.
    let ebox = host.ebox.filter(|u| u.target == host.target);
    let mut draw_text: &str = text;
    let mut draw_rect = host.rect;
    let mut draw_justify = crate::ui::source_text::Justify {
        h: style.justify_h,
        v: style.justify_v,
    };
    let mut text_clip = host.clip;
    // Hoisted: the band scissor below admits the ink the shadow puts under the fill.
    let shadow_delta = style.shadow.map(|sh| {
        (
            shadow_offset_px(sh.offset[0] * host.scale * host.font_scale),
            shadow_offset_px(-sh.offset[1] * host.scale * host.font_scale),
        )
    });
    // A message line's scissor gives back the ink the seat nudge and the shadow put below its
    // band, at the bottom edge only: the top edge still clips a half-fitting scrollback line.
    if matches!(host.target, ZTarget::Frame(_)) {
        if let Some(c) = text_clip.as_mut() {
            c.max.y += band_clip_slack(shadow_delta.map(|(_, dy)| dy));
        }
    }
    let mut ebox_geom = None;
    if ebox.is_some() || style.edit_line {
        let (x0, top, cell_h) = crate::ui::source_text::line_origin(
            &mut atlas.lock(),
            text,
            host.rect,
            draw_justify,
            spec,
        );
        ebox_geom = Some((x0, top, cell_h));
        // The window fits its region once the flush has windowed it; between an edit and that
        // flush the region holds the text from the window's start, so it is cut at the region. A
        // multi-line region is only as tall as its text, and the reference clips neither it nor
        // the caret texture (`E+0x368`), which after a trailing break stands a line below it:
        // only a ScrollFrame's clip applies.
        if style.edit_line {
            text_clip = Some(host.clip.map_or(host.rect, |c| c.intersect(host.rect)));
            draw_rect = Rect::new(x0, host.rect.min.y, x0 + 100_000.0, host.rect.max.y);
            draw_justify = crate::ui::source_text::Justify {
                h: JustifyH::Left,
                v: style.justify_v,
            };
        }
    }
    if let (true, Some(ui), Some((x0, top, cell_h))) = (PAINT, ebox, ebox_geom) {
        // A multiline box draws wrapped (its region is TOP/LEFT already); the caret and the
        // selection seat by `(row, x)` at the wrap's row pitch.
        for &(row, sx0, sx1) in &ui.selection {
            let hc = ui.highlight_color.to_f32();
            #[allow(clippy::cast_precision_loss)]
            let ry = top + row as f32 * cell_h;
            // The engine's selection x-span is in UI units.
            out.push(UiQuad {
                rect: Rect::new(
                    x0 + sx0 * host.scale,
                    ry,
                    x0 + sx1 * host.scale,
                    ry + cell_h,
                ),
                z_key: host.z,
                texture: None,
                uv: UvRect::FULL,
                color: [hc[0], hc[1], hc[2], hc[3] * host.alpha],
                corner_colors: None,
                blend: benilla_ui::script::BlendMode::Blend,
                circular: false,
                desaturated: false,
                premultiplied: false,
                gamma_texel: false,
                alpha_test: None,
                uv_clamp: None,
                clip: text_clip,
                rotation: 0.0,
                mask: None,
                corners: None,
            });
        }
    }
    // A region FontString whose wrapped text needs more lines than its rect holds draws
    // `prefix + "..."` (`CSimpleFontString` `0x771ec0`); an editbox never truncates and a message
    // line sizes to its text. Before the shadow, which the client draws from the same string.
    let ellipsized = match host.target {
        ZTarget::Region(region) if ebox.is_none() && !style.edit_line => {
            crate::ui::source_text::ellipsize_to_fit(atlas, region, draw_text, draw_rect, spec)
        }
        _ => None,
    };
    if let Some(display) = ellipsized.as_deref() {
        draw_text = display;
    }
    // The probe prints the displayed string, after the ellipsis and the editbox window.
    let probe = *TEXT_PROBE;
    if probe {
        // For the focused editbox, the engine's caret x and the drawn width, which must agree.
        let ebox_geom = ebox.map(|ui| {
            let ink =
                crate::ui::source_text::measure_text(&mut atlas.lock(), draw_text, None, spec).0;
            format!(" caret={:.1} ink={ink:.1}", ui.caret_x * host.scale)
        });
        // `px` is the drawn height, after the cap, the seam and the frame scale.
        info!(
            "text probe: [{:.0},{:.0} {:.0}x{:.0}] h={:?} px={:?} flags={:?} face={:?}{} {:?}",
            draw_rect.min.x,
            draw_rect.min.y,
            host.rect.width(),
            host.rect.height(),
            style.font_height,
            spec.height,
            style.outline.flags_text(style.monochrome),
            spec.path.unwrap_or("<none — the fallback face>"),
            ebox_geom.unwrap_or_default(),
            draw_text.chars().take(60).collect::<String>()
        );
    }
    // The font object's `<Shadow>` (`MasterFont`'s `(1, -1)` black, `Fonts.xml:55`, which most
    // GameFonts inherit): the fill's layout and cells again at the offset in the shadow colour,
    // pushed first so the stable sort draws it behind. WoW's `y="-1"` is down: screen `dy = −y`.
    if let (true, Some(sh), Some((dx, dy))) = (PAINT, style.shadow, shadow_delta) {
        let srect = Rect::new(
            draw_rect.min.x + dx,
            draw_rect.min.y + dy,
            draw_rect.max.x + dx,
            draw_rect.max.y + dy,
        );
        let shadow_spec = crate::ui::source_text::FontSpec { ..spec };
        let shadow_color = sh.color.to_f32();
        let mut sq = layout_text_quads(
            &mut atlas.lock(),
            draw_text,
            srect,
            shadow_color,
            draw_justify,
            host.z,
            shadow_spec,
            seat,
        );
        for q in &mut sq {
            // Markup tints ride the fill only; the alpha is [`shadow_alpha`].
            q.color = [
                shadow_color[0],
                shadow_color[1],
                shadow_color[2],
                shadow_alpha(q.color[3], base_color[3], host.alpha),
            ];
            q.clip = text_clip;
        }
        out.extend(sq);
    }
    let mut glyphs = if let Some(fh) = style.link_owner {
        // A text whose links take buttons: collect them for the click hit-test.
        let mut spans = Vec::new();
        let g = super::layout::layout_text::<PAINT>(
            &mut atlas.lock(),
            draw_text,
            draw_rect,
            base_color,
            draw_justify,
            host.z,
            spec,
            seat,
            Some(&mut spans),
        );
        for sp in spans {
            // Back to the engine's y-up UI units.
            link_spans.push((
                fh,
                benilla_ui::layout::Rect::new(
                    (host.screen_h - sp.rect.max.y) / host.scale,
                    sp.rect.min.x / host.scale,
                    (host.screen_h - sp.rect.min.y) / host.scale,
                    sp.rect.max.x / host.scale,
                ),
                sp.link,
                sp.markup,
            ));
        }
        g
    } else {
        layout_text_quads(
            &mut atlas.lock(),
            draw_text,
            draw_rect,
            base_color,
            draw_justify,
            host.z,
            spec,
            seat,
        )
    };
    if !PAINT {
        return;
    }
    for q in &mut glyphs {
        q.color[3] *= host.alpha;
        q.clip = text_clip;
    }
    // The seat probe: the fill's ink rows relative to the rect top, to compare with the
    // vertical-seat law's `d + ascender` (`0x5d1360`); the shadow's quads are not in `glyphs`.
    out.extend(glyphs);
    // The caret: a solid bar one line cell tall at the engine's x, pushed after the glyphs to
    // draw on top. It is 4 script units of the box's scale wide (`0x77ba2d`-`0x77ba67`, the same
    // value `SetWidth(4)` stores) and takes the box's text colour, alpha included, whenever its
    // font changes colour (`0x77e2a0`, `0x77e310`); the constructor's white (`0x779ccc`) is only
    // the colour before one. A single-line box's cut keeps its own bar's width past the edge,
    // where a full window's caret stands.
    if let (Some(ui), Some((x0, top, cell_h))) = (ebox, ebox_geom) {
        let caret_w = caret_width_px(host.scale, host.font_scale);
        let caret_clip = if style.edit_line {
            let mut r = host.rect;
            r.max.x += caret_w;
            Some(host.clip.map_or(r, |c| c.intersect(r)))
        } else {
            text_clip
        };
        if host.caret_pinned || ui.caret_on {
            #[allow(clippy::cast_precision_loss)]
            let top = top + ui.caret_row as f32 * cell_h;
            // `caret_x` is in engine UI units.
            let cx = x0 + ui.caret_x * host.scale;
            out.push(UiQuad {
                rect: Rect::new(cx, top, cx + caret_w, top + cell_h),
                z_key: host.z,
                texture: None,
                uv: UvRect::FULL,
                color: [
                    base_color[0],
                    base_color[1],
                    base_color[2],
                    base_color[3] * host.alpha,
                ],
                corner_colors: None,
                blend: benilla_ui::script::BlendMode::Blend,
                circular: false,
                desaturated: false,
                premultiplied: false,
                gamma_texel: false,
                alpha_test: None,
                uv_clamp: None,
                clip: caret_clip,
                rotation: 0.0,
                mask: None,
                corners: None,
            });
        }
    }
}

/// An EditBox caret's width in script units: `0x77b8c0` sets it to `4.0` over `1024` times the
/// aspect scale `0.75·a` (`0x77ba2d`-`0x77ba67`), which is exactly what `SetWidth(4)` stores
/// (`0x7a1fce`-`0x7a1feb`), so it is 4 units of the box's own scale at every aspect.
const CARET_UNITS: f32 = 4.0;

/// The caret's width in px: [`CARET_UNITS`] at the seam scale and the box's effective scale.
fn caret_width_px(scale: f32, font_scale: f32) -> f32 {
    CARET_UNITS * scale * font_scale
}

/// How far below its band a message-frame line's ink reaches, in the rect's px space: the seat
/// nudge ([`crate::ui::source_text::UI_SEAT_NUDGE`]) plus a falling shadow's offset.
fn band_clip_slack(shadow_dy: Option<f32>) -> f32 {
    crate::ui::source_text::UI_SEAT_NUDGE + shadow_dy.map_or(0.0, |dy| dy.max(0.0))
}

/// One axis of the drop shadow's offset in the rect's px space, rounded half away from zero to a
/// whole pixel (`0x5c6fa0`, `0x5c7010`, at `0x5c877e`, `0x5c878b`; the `floor` after, `0x5c8796`,
/// is then a no-op), so an offset under half a pixel is 0 and the shadow sits under the text. Fill
/// and shadow each take the client's vertical snap, `ceil(y − 0.5)`, which commutes only with an
/// integer translate: a fractional offset makes the gap between them alternate between 1 and 2 px.
fn shadow_offset_px(scaled: f32) -> f32 {
    scaled.round()
}

/// A shadow glyph's alpha, every scalar the fill rides plus its own: `layout` (the `<Shadow>`
/// colour's alpha times the write-on gradient), `fill` (the fill colour's alpha, which
/// `SetTextColor` and a MessageFrame line's fade move) and `host` (the effective frame alpha).
fn shadow_alpha(layout: f32, fill: f32, host: f32) -> f32 {
    layout * fill * host
}
