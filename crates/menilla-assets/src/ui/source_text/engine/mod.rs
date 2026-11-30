//! The font engine: an on-demand glyph cache keyed by exact integer device-pixel size. The
//! reference keeps a `CGxFont` per face, flags and size `min(32, round(H · max(reqSize, 2/H)))`
//! (`0x5ca030` → `[CGxFont+0x24c]`), rasterizes each glyph on first use (`NewCodeDesc`,
//! `0x5cabd0`) into up to 8 pages (`[CGxFont+0x18c]`; cell setter `0x5cf360`, free-slot search
//! `0x5cf5a0`) with no subpixel phase, and draws it 1:1, as `CSimpleFontString` sets the
//! one-to-one bit (`+0x120 & 0x200`, `0x770dd3`): a string lays out at its raster size.
//!
//! Deviation: text the reference magnifies from a smaller raster is rasterized at its true size
//! here: a `SetTextHeight` size (the bit cleared at `0x771600`), an em past 32 px, and 3-D unit
//! names (`UNIT_NAME_FONT`, em 32, string flag `0x80`), because the 32 px cap is a raster-memory
//! budget that blurs big text on a modern display ([`super::FONTSTRING_EM_CAP`]).
//!
//! Deviation: the reference flushes every glyph cache on a window resize (`0x5c2b50` →
//! `0x5ca6f0`); this keeps the old cells, because nameplate meshes bake UVs and a flush would
//! rebuild them every resize frame.
//!
//! Lock discipline: the render path and the script VM's measurer share this engine behind one lock,
//! so nothing may hold it across a call into the VM; a leaf entry point releases it on return.

mod faces;

mod mono;
mod sfnt;
mod smooth;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::ui::source_text::Rect;
use cosmic_text::{
    Attrs, Buffer, CacheKey, CacheKeyFlags, Family, FontSystem, Metrics, Shaping, SwashCache, Wrap,
};

use log::{info, warn};

use faces::{charmap_glyph, hhea_ascent_ratio, register_font, unicode_charmap, CLIENT_FONTS};

use super::outline::{mono_cell, outlined_cell, Bake};
use super::pack::{Cell, Sheet};

/// The raster size floor in device pixels, the reference's `max(2, …)` (`0x5ca030`).
const MIN_PPEM: u16 = 2;

/// The raster size ceiling in device pixels, a backstop: reaching it is an upstream bug. The
/// reference's 32 px cap is applied in logical units, to UI text only ([`super::fontstring_em`]).
const MAX_PPEM: u16 = 256;

// ── The cache's own types ──

struct Face {
    id: fontdb::ID,
    path: String,
    family: String,
    /// The CSS axes the shaper matches on, read off the face ([`faces::Registered`]).
    weight: fontdb::Weight,
    style: fontdb::Style,
    stretch: fontdb::Stretch,
    /// `hhea.asc / (asc + |desc|)`; Friz's 0.794 when the tables do not parse.
    ascent_ratio: f32,
    /// The face's own tables, for FreeType's metrics ([`sfnt::Sfnt::glyph`]); `None` for a font
    /// with no TrueType outlines, which falls back to the shaper's.
    sfnt: Option<Arc<sfnt::Sfnt>>,
    /// The cmap encoding record characters map through ([`faces::unicode_charmap`]).
    charmap: u16,
}

/// `(face, glyph, ppem, bake)`: one bitmap per exact device-pixel size and bake.
type GlyphKey = (fontdb::ID, u16, u16, Bake);

/// One rasterized cell, all in physical px; the layout divides by [`TextEngine::dpi`].
#[derive(Clone, Copy, Debug)]
pub struct GlyphInfo {
    pub uv: Rect,
    pub px_w: f32,
    pub px_h: f32,
    /// Swash convention: `left` rightward from the pen, `top` upward from the baseline.
    pub bearing_x: f32,
    pub bearing_top: f32,
}

/// One glyph a character shaped to: what the pen needs, with no bitmap.
#[derive(Clone, Copy, Debug)]
pub struct GlyphRef {
    pub glyph_id: u16,
    /// Swash's raster key at zero subpixel offset, so another bake needs no re-shaping.
    key: CacheKey,
    /// The advance in whole physical px, as the reference's FreeType rounds it
    /// ([`sfnt::GlyphPx::advance`]); the step law adds its bias ([`TextEngine::step`]).
    pub px: f32,
    /// The glyph as its line's last, in physical px ([`sfnt::GlyphPx::ink`]).
    pub ink: f32,
    /// Offset from the baseline in physical px; 0 for every glyph the four client faces shape.
    pub y_off: f32,
}

impl GlyphRef {
    fn cell_key(&self, ppem: u16, bake: Bake) -> GlyphKey {
        (self.key.font_id, self.glyph_id, ppem, bake)
    }
}

/// One character at one `(face, ppem)`. The step law is per glyph ([`TextEngine::step`]), so a
/// character shaping to two glyphs would take two steps; in the client faces none does.
pub struct CharCell {
    pub glyphs: Vec<GlyphRef>,
}

/// What the cache instrument (`WOW_GLYPH_CACHE=1`) counts.
#[derive(Default, Clone, Copy)]
struct CacheStats {
    chars_shaped: u64,
    cells_rasterized: u64,
    resets: u64,
}

// ── The engine ──

/// The shipping bundle/patch chain plus the host's optional guarded profile files.
struct FontSource {
    chain: Arc<Mutex<Arc<benilla_formats::Chain>>>,
    addons: crate::addon_files::AddonFiles,
}

/// The font engine: faces, the two caches, and the texture sheet.
pub struct TextEngine {
    font_system: FontSystem,
    swash: SwashCache,
    faces: Vec<Face>,
    /// Lowercased font path to face index: the four client faces, then any path loaded on demand.
    path_to_face: HashMap<String, usize>,
    /// Where an unmapped face is read from; `None` only in a VM with no install.
    source: Option<FontSource>,
    /// Missing font paths are read and warned once for this atlas lifetime.
    missing_fonts: HashSet<String>,
    default_face: usize,
    // Game localization extension: explicit CJK face, no system-font auto-discovery.
    fallback_face: Option<usize>,
    fallback_glyphs: std::collections::BTreeSet<char>,
    /// The window's `scale_factor`. Every raster size derives from it ([`Self::ppem`]), so a
    /// change invalidates no cell, only the measures taken under the old value.
    dpi: f32,
    /// `(face, ppem, char)` to pen metrics; never touches the GPU, so the VM's measurer fills it.
    chars: HashMap<(usize, u16, char), CharCell>,
    /// `(face, glyph, ppem, bake)` to cell; `None` for no ink or no room, so a miss is paid once.
    cells: HashMap<GlyphKey, Option<GlyphInfo>>,
    sheet: Sheet,
    /// Bumped on a [reset][Sheet::reset], the only event that moves a UV, so it is what a
    /// cross-frame holder of glyph UVs (world label consumers) watches.
    generation: u64,
    /// Set when an allocation failed; acted on at the frame boundary, never mid-string.
    reset_pending: bool,
    complained: HashSet<char>,
    substituted: HashSet<usize>,
    over_ceiling: bool,
    stats: CacheStats,
}

/// A `cosmic-text` font system over an empty database: the client's faces are the only faces.
/// `FontSystem::new()` loads the system fonts, and `get_font_matches` shapes with the first face in
/// the database that can draw a character, so a system face would silently stand in for a client
/// face. A character its own face's charmap lacks draws and measures nothing, as in the reference
/// ([`TextEngine::ensure_char`]). The locale only picks which language's family name a face
/// answers to.
fn client_font_system() -> FontSystem {
    FontSystem::new_with_locale_and_db("en-US".to_string(), fontdb::Database::new())
}

impl TextEngine {
    /// Register the client TTFs, each read as a font face opens ([`read_font_bytes`]); `None`, and
    /// no text, without Friz Quadrata.
    pub fn load(chain: impl Into<Arc<benilla_formats::Chain>>, dpi: f32) -> Option<Self> {
        let mut font_system = client_font_system();
        let mut faces: Vec<Face> = Vec::new();
        let mut path_to_face = HashMap::new();
        let source = FontSource {
            chain: Arc::new(Mutex::new(chain.into())),
            addons: Default::default(),
        };
        for &path in CLIENT_FONTS {
            let Some(bytes) = read_font_bytes(&source, path) else {
                warn!("ui_text: failed to read {path} from the shipping font chain");
                continue;
            };
            let Some(charmap) = unicode_charmap(&bytes) else {
                warn!("ui_text: {path} has no Unicode charmap, so it does not open");
                continue;
            };
            let ascent_ratio = hhea_ascent_ratio(&bytes).unwrap_or(0.794);
            let sfnt = sfnt::Sfnt::parse(bytes.clone()).map(Arc::new);
            match register_font(&mut font_system, bytes) {
                Ok(r) => {
                    path_to_face.insert(path.to_ascii_lowercase(), faces.len());
                    faces.push(Face {
                        id: r.id,
                        path: path.to_string(),
                        family: r.family,
                        weight: r.weight,
                        style: r.style,
                        stretch: r.stretch,
                        ascent_ratio,
                        sfnt,
                        charmap,
                    });
                }
                Err(e) => warn!("ui_text: failed to register {path}: {e:#}"),
            }
        }
        let default_face = *path_to_face.get(&CLIENT_FONTS[0].to_ascii_lowercase())?;
        info!(
            "ui_text: font engine ready — {} face(s), glyphs rasterized on demand at {dpi}× \
             device pixels",
            faces.len()
        );
        Some(Self {
            font_system,
            swash: SwashCache::new(),
            faces,
            path_to_face,
            source: Some(source),
            missing_fonts: HashSet::new(),

            default_face,
            fallback_face: None,
            fallback_glyphs: Default::default(),
            dpi,
            chars: HashMap::new(),
            cells: HashMap::new(),
            sheet: Sheet::new(),
            generation: 0,
            reset_pending: false,
            complained: HashSet::new(),
            substituted: HashSet::new(),
            over_ceiling: false,
            stats: CacheStats::default(),
        })
    }

    /// The face a font path resolves to, loading it on first use: `SetFont`, `<FontString font=>`
    /// and `CreateFont` take any path, an addon's own TTF included. A path that will not load
    /// warns once and falls back to Friz; the reference leaves the string on the font object it
    /// inherits when a `CGxFont` fails to build.
    pub fn face_for(&mut self, path: Option<&str>) -> usize {
        let Some(p) = path.filter(|p| !p.is_empty()) else {
            return self.default_face;
        };
        let key = p.to_ascii_lowercase();
        if let Some(&i) = self.path_to_face.get(&key) {
            return i;
        }
        if self.missing_fonts.contains(&key) {
            return self.default_face;
        }
        match self.load_face(p, &key) {
            Some(i) => i,
            None => {
                warn!(
                    "ui_text: font miss: '{p}' does not load from the loose files or the patch \
                     chain — falling back to {}",
                    CLIENT_FONTS[0]
                );
                self.missing_fonts.insert(key);
                self.default_face
            }
        }
    }

    fn load_face(&mut self, path: &str, key: &str) -> Option<usize> {
        let source = self.source.as_ref()?;
        let bytes = read_font_bytes(source, path)?;
        let Some(charmap) = unicode_charmap(&bytes) else {
            warn!("ui_text: {path} has no Unicode charmap, so it does not open");
            return None;
        };
        let ascent_ratio = hhea_ascent_ratio(&bytes).unwrap_or(0.794);
        let sfnt = sfnt::Sfnt::parse(bytes.clone()).map(Arc::new);
        let r = register_font(&mut self.font_system, bytes)
            .inspect_err(|e| warn!("ui_text: failed to register {path}: {e:#}"))
            .ok()?;
        let index = self.faces.len();
        self.faces.push(Face {
            id: r.id,
            path: path.to_string(),
            family: r.family,
            weight: r.weight,
            style: r.style,
            stretch: r.stretch,
            ascent_ratio,
            sfnt,
            charmap,
        });
        self.path_to_face.insert(key.to_string(), index);
        info!("ui_text: loaded font face {path}");
        Some(index)
    }

    /// The size law: a logical height becomes the integer device-pixel size it is rasterized,
    /// measured and drawn at, the reference's `round((height/768)·deviceH)` with the 768 seam
    /// already folded into `logical` by [`super::drawn_px`].
    pub fn ppem(&mut self, logical: f32) -> u16 {
        let px = (logical * self.dpi).round();
        if !px.is_finite() {
            return MIN_PPEM;
        }
        if px > f32::from(MAX_PPEM) && !self.over_ceiling {
            self.over_ceiling = true;
            warn!(
                "ui_text: a {logical} logical-px request rasterizes at {px} device px, past the \
                 {MAX_PPEM} ceiling — clamped. A size this large is an upstream bug, not a font."
            );
        }
        (px as i64).clamp(i64::from(MIN_PPEM), i64::from(MAX_PPEM)) as u16
    }

    /// The logical height a ppem draws at. Pitch, block height and every measured extent use it,
    /// not the requested height, so they match the rounded size on screen.
    pub fn logical_size(&self, ppem: u16) -> f32 {
        f32::from(ppem) / self.dpi
    }

    /// Physical px per logical px, the divisor that brings cell metrics into logical space.
    pub fn dpi(&self) -> f32 {
        self.dpi
    }

    /// The face's ascender fraction, the `[CGxFont+0x17c]` term each line's baseline seats on.
    pub fn ascent_ratio_of(&self, face: usize) -> f32 {
        self.faces.get(face).map_or(0.794, |f| f.ascent_ratio)
    }

    /// The logical size a request actually draws at, for world-pass callers that normalize their
    /// own geometry against the size law (world label consumers).
    pub fn drawn_size(&mut self, logical: f32) -> f32 {
        let ppem = self.ppem(logical);
        self.logical_size(ppem)
    }

    /// [`Self::ascent_ratio_of`] by font path, for a caller that already holds the lock.
    pub fn ascent_ratio(&mut self, path: Option<&str>) -> f32 {
        let face = self.face_for(path);
        self.ascent_ratio_of(face)
    }

    /// Shape and rasterize whatever `text` lacks at this `(face, ppem, bake)`, so every lookup
    /// after it hits; the reference does this per character in its layout kernels (`0x5cabd0`).
    /// `AllGlyphsCached` (`0x5c9fa0`) is not this: it gates geometry invalidation after eviction.
    pub fn ensure_str(&mut self, face: usize, ppem: u16, bake: Bake, text: &str) {
        for ch in text.chars() {
            self.ensure_char(face, ppem, Some(bake), ch);
        }
    }

    /// [`Self::ensure_str`] without the raster: shape what is missing, so a string that is measured
    /// and never drawn never touches the sheet. Deviation: the reference's measure kernels
    /// (`0x5c6940`, `0x5c6b70`, `0x5c6c50`, `0x5c7300`, `0x5c7470`) rasterize each character, but
    /// the step law reads only the advance, so skipping the bitmap changes no width.
    pub fn ensure_metrics(&mut self, face: usize, ppem: u16, text: &str) {
        for ch in text.chars() {
            self.ensure_char(face, ppem, None, ch);
        }
    }

    /// Set the DPI under a test. Otherwise only `gpu::publish_sheet` sets it, at the frame
    /// boundary: a mid-frame change would put two raster sizes in one laid-out string.

    /// One character: shape it alone into its [`CharCell`] and rasterize its glyphs for `bake`.
    /// Alone, so a glyph's metrics hold no neighbour term (the pair kern is [`Self::step`]'s) and
    /// one table answers a measure and a draw.
    fn ensure_char(&mut self, face: usize, ppem: u16, bake: Option<Bake>, ch: char) {
        if let Some(known) = self.chars.get(&(face, ppem, ch)) {
            let Some(bake) = bake else { return };
            // The pen metrics are cached; the cells for this bake may not be.
            if known
                .glyphs
                .iter()
                .all(|g| self.cells.contains_key(&g.cell_key(ppem, bake)))
            {
                return;
            }
            let glyphs = known.glyphs.clone();
            for g in &glyphs {
                self.ensure_cell(ppem, bake, g);
            }
            return;
        }
        // A control character (`\n`, which the markup parser takes as a line break) has no glyph
        // by design: an empty cell, before any shaping, so it neither re-shapes nor warns.
        if ch.is_control() {
            self.chars
                .insert((face, ppem, ch), CharCell { glyphs: Vec::new() });
            return;
        }
        let Some(f) = self.faces.get(face) else {
            return;
        };
        let (face_id, family, weight, style, stretch) =
            (f.id, f.family.clone(), f.weight, f.style, f.stretch);
        // The face's own charmap answers first, as `FT_Get_Char_Index` (`0x7ce960`) does ahead of
        // the load (`0x5d1154`): a code point it lacks fails the glyph (`0x5d1162`), so the lookup
        // `0x5cabd0` returns none and the line builder skips the character with no quad and no
        // step (`0x5cced6`). The shaper would draw the face's `.notdef` box in its place.
        let charmap = f.charmap;
        let mapped = self
            .font_system
            .db()
            .with_face_data(face_id, |data, index| {
                charmap_glyph(data, index, charmap, ch)
            })
            .flatten();
        if mapped.is_none() {
            if let Some(fallback) = self.fallback_face.filter(|&f| f != face) {
                self.ensure_char(fallback, ppem, bake, ch);
                if let Some(cell) = self
                    .chars
                    .get(&(fallback, ppem, ch))
                    .filter(|c| !c.glyphs.is_empty())
                {
                    let glyphs = cell.glyphs.clone();
                    self.fallback_glyphs.insert(ch);
                    self.chars.insert((face, ppem, ch), CharCell { glyphs });
                    return;
                }
            }
            if self.complained.insert(ch) {
                info!(
                    "ui_text: {} has no glyph for {ch:?}; it draws nothing",
                    self.faces.get(face).map_or("?", |f| f.path.as_str())
                );
            }
            self.chars
                .insert((face, ppem, ch), CharCell { glyphs: Vec::new() });
            return;
        }
        let attrs = Attrs::new()
            .family(Family::Name(&family))
            .weight(weight)
            .style(style)
            .stretch(stretch);
        let px = f32::from(ppem);
        let mut glyphs: Vec<GlyphRef> = Vec::new();
        let mut shaped_by = None;
        {
            let mut buf = Buffer::new(&mut self.font_system, Metrics::new(px, px));
            buf.set_wrap(&mut self.font_system, Wrap::None);
            let mut one = [0u8; 4];
            buf.set_text(
                &mut self.font_system,
                ch.encode_utf8(&mut one),
                &attrs,
                Shaping::Advanced,
                None,
            );
            buf.shape_until_scroll(&mut self.font_system, false);
            for run in buf.layout_runs() {
                for g in run.glyphs {
                    // A lone first glyph sits at x = y = 0: the zero-subpixel raster key.
                    let physical = g.physical((0.0, 0.0), 1.0);
                    shaped_by.get_or_insert(g.font_id);
                    glyphs.push(GlyphRef {
                        glyph_id: g.glyph_id,
                        key: physical.cache_key,
                        px: g.w.floor(),
                        ink: 0.0,
                        y_off: g.y,
                    });
                }
            }
        }
        // Naming a face to `cosmic-text` is a query that takes the first face able to draw the
        // character, so an unmatched family draws and measures in another face: warned once.
        if let Some(got) = shaped_by.filter(|&got| got != face_id) {
            if self.substituted.insert(face) {
                let got_name = self
                    .font_system
                    .db()
                    .face(got)
                    .map_or_else(|| format!("{got:?}"), |i| i.post_script_name.clone());
                let want = self.faces.get(face).map_or("?", |f| f.path.as_str());
                warn!(
                    "ui_text: '{want}' loaded as family {family:?} (weight {}, style {style:?}) \
                     but {ch:?} shaped in {got_name} instead — text in this face draws and \
                     measures in the wrong one",
                    weight.0
                );
            }
        }
        if glyphs.is_empty() {
            // No face shaped it: it draws and measures nothing, and warns once.
            if self.complained.insert(ch) {
                warn!("ui_text: no glyph for {ch:?} in any registered face");
            }
            // Cache the miss as an empty cell, or every frame's pre-warm shapes it again.
            self.chars.insert((face, ppem, ch), CharCell { glyphs });
            return;
        }
        self.stats.chars_shaped += 1;
        // The metrics off the face's own tables, as FreeType computes them; a glyph another face
        // shaped keeps the shaper's advance and reads its ink off the outline.
        let sfnt = self.faces.get(face).and_then(|f| f.sfnt.clone());
        for g in &mut glyphs {
            let own = sfnt
                .as_deref()
                .filter(|_| g.key.font_id == face_id)
                .and_then(|t| t.glyph(g.glyph_id, ppem));
            match own {
                Some(m) => (g.px, g.ink) = (m.advance, m.ink),
                None => g.ink = glyph_ink(&mut self.swash, &mut self.font_system, g.key, ppem),
            }
        }
        if let Some(bake) = bake {
            for g in &glyphs {
                self.ensure_cell(ppem, bake, g);
            }
        }
        self.chars.insert((face, ppem, ch), CharCell { glyphs });
    }

    /// The step from glyph `left` to the glyph after it in device px, `ComputeStep` (`0x5ca2d0`):
    /// `ceil(stepBase + min(kern, 0) · x_ppem/upem)`, the sum narrowed to f32 (`0x5ca378`) before
    /// the ceil (`0x73fdf5`). `stepBase` is the whole-pixel advance plus the law's bias
    /// (`step_extra`: `0x5d12a9`, and `0x5ca2b0` for THICK); the kern is the face's unscaled pair
    /// value (`FT_Get_Kerning` mode 2). With no glyph after it, the step is the base.
    pub fn step(
        &self,
        face: usize,
        ppem: u16,
        step_extra: f32,
        left: &GlyphRef,
        right: Option<&GlyphRef>,
    ) -> f32 {
        let base = left.px + step_extra;
        let Some(right) = right else {
            return base;
        };
        let Some(f) = self
            .faces
            .get(face)
            .filter(|f| f.id == left.key.font_id)
            .or_else(|| self.faces.iter().find(|f| f.id == left.key.font_id))
        else {
            return base;
        };
        let Some(t) = f.sfnt.as_deref() else {
            return base;
        };
        if left.key.font_id != f.id || right.key.font_id != f.id {
            return base;
        }
        let kern = t.neg_kern(left.glyph_id, right.glyph_id);
        if kern == 0 {
            return base;
        }
        let sum = f64::from(base) + f64::from(kern) * f64::from(t.kern_scale(ppem));
        (sum as f32).ceil()
    }

    /// Rasterize and pack one glyph's cell, unless it is already there. The raster is FreeType's
    /// unhinted one off the face's own outline, 1-bit for a monochrome bake ([`mono::rasterize`])
    /// and smooth otherwise ([`smooth::rasterize`]); a glyph another face shaped, whose tables are
    /// not held, takes the shaper's unhinted antialiased raster.
    ///
    /// The cell's left edge sits at `ceil(horiBearingX)` from the pen, the quad x of `0x5ccbe0`
    /// (`0x5cb080` mode 0, `0x5cd099`), not at the bitmap's `floor(xMin)`; the bakes put the ink
    /// `pad` columns in (`0x5cf237` plain, `0x5ce481`/`0x5cea7e` outlined, `0x5ce48a`/`0x5cea87` one more for THICK).
    /// Its top sits `pad` rows over FreeType's `bitmap_top`, which the reference's vertical seat
    /// (`0x5d1360`) hangs from the ascender, so the ink keeps the bitmap's own row. Only the
    /// raster's first `ppem` rows are baked ([`em_rows`]), before any ring, and they keep their rows.
    fn ensure_cell(&mut self, ppem: u16, bake: Bake, g: &GlyphRef) {
        let key = g.cell_key(ppem, bake);
        if self.cells.contains_key(&key) {
            return;
        }
        let outline = self
            .faces
            .iter()
            .find(|f| f.id == g.key.font_id)
            .and_then(|f| f.sfnt.clone())
            .and_then(|t| t.outline(g.glyph_id, ppem));
        // `(cell, w, h, pad, bearing, top)`: the baked cell, its ring's reach, and the bitmap's
        // seat in whole px.
        let baked = match &outline {
            Some(o) if bake.mono => mono::rasterize(o, ppem).map(|m| {
                let (bits, rows) = em_rows(m.bits, m.w, m.h, ppem);
                let (rgba, w, h, pad) = mono_cell(&bits, m.w, rows, bake.radius, self.dpi);
                (OwnedCell::Rgba(rgba), w, h, pad, o.bearing(), m.top)
            }),
            Some(o) => smooth::rasterize(o).map(|m| {
                let (cov, rows) = em_rows(m.coverage, m.w, m.h, ppem);
                let (cell, w, h, pad) = self.coverage_cell(cov, m.w, rows, bake);
                (cell, w, h, pad, o.bearing(), m.top)
            }),
            None => self.shaper_raster(g.key).map(|(cov, p, bearing)| {
                let (cov, rows) = em_rows(cov, p.width, p.height, ppem);
                let (cell, w, h, pad) = self.coverage_cell(cov, p.width, rows, bake);
                (cell, w, h, pad, Some(bearing), p.top)
            }),
        };
        let Some((cell, w, h, pad, Some(bearing), top)) = baked else {
            // Whitespace / zero-ink glyph: real metrics, no cell.
            self.cells.insert(key, None);
            return;
        };
        self.stats.cells_rasterized += 1;
        let uv = self.sheet.alloc(w, h, &cell.as_cell());
        self.place(key, uv, w, h, bearing as f32, (top + pad as i32) as f32);
    }

    /// A coverage bitmap baked for `bake`: as it is when plain, ringed when outlined, the cell then
    /// grown by `pad` texels each side. `(cell, w, h, pad)`.
    fn coverage_cell(
        &self,
        cov: Vec<u8>,
        w: u32,
        h: u32,
        bake: Bake,
    ) -> (OwnedCell, u32, u32, u32) {
        if bake.radius == 0 {
            return (OwnedCell::Coverage(cov), w, h, 0);
        }
        let (rgba, ow, oh, pad) = outlined_cell(&cov, w, h, bake.radius, self.dpi);
        (OwnedCell::Rgba(rgba), ow, oh, pad)
    }

    /// The shaper's unhinted antialiased raster of a glyph, its placement and `ceil` of its
    /// outline's `xMin`, for a glyph whose face's tables are not held; `None` with no ink.
    fn shaper_raster(&mut self, key: CacheKey) -> Option<(Vec<u8>, cosmic_text::Placement, i32)> {
        let key = CacheKey {
            flags: key.flags | CacheKeyFlags::DISABLE_HINTING,
            ..key
        };
        let Self {
            swash, font_system, ..
        } = self;
        let (x0, ..) = outline_box(swash, font_system, key)?;
        let image = swash.get_image_uncached(font_system, key)?;
        let p = image.placement;
        (p.width > 0 && p.height > 0).then(|| (image.data, p, x0.ceil() as i32))
    }

    /// Record a packed cell, or its absence when the sheet had no room.
    fn place(&mut self, key: GlyphKey, uv: Option<Rect>, w: u32, h: u32, bx: f32, bt: f32) {
        match uv {
            Some(uv) => {
                self.cells.insert(
                    key,
                    Some(GlyphInfo {
                        uv,
                        px_w: w as f32,
                        px_h: h as f32,
                        bearing_x: bx,
                        bearing_top: bt,
                    }),
                );
            }
            None => self.note_exhausted(key),
        }
    }

    /// The sheet could not fit a cell: record it empty, so the glyph is missing for at most one
    /// frame, and ask for a reset at the frame boundary, not here, where glyphs already pushed this
    /// frame hold UVs into the sheet. Deviation: the reference evicts the least recently used glyph
    /// and repacks its hole (`0x5cad2b`, over `[CGxFont+0x64..0x6c]`); this drops every cell,
    /// because a shelf allocator cannot reclaim an interior cell and the sheet is far larger than
    /// the reference's 256×256 pages.
    fn note_exhausted(&mut self, key: GlyphKey) {
        self.cells.insert(key, None);
        if !self.reset_pending {
            self.reset_pending = true;
            let (used, total) = self.sheet.occupancy();
            warn!(
                "ui_text: glyph sheet full ({used}/{total} texels, {} cells) — resetting at the \
                 frame boundary",
                self.cells.len()
            );
        }
    }

    /// One character's pen metrics, once ensured; a character no face shapes has no glyphs.
    pub fn char_cell(&self, face: usize, ppem: u16, ch: char) -> Option<&CharCell> {
        self.chars.get(&(face, ppem, ch))
    }

    /// One glyph's cell; `None` for a zero-ink glyph, and for one frame after the sheet fills.
    pub fn cell(&self, face: usize, ppem: u16, bake: Bake, glyph_id: u16) -> Option<GlyphInfo> {
        let id = self.faces.get(face)?.id;
        self.cells
            .get(&(id, glyph_id, ppem, bake))
            .copied()
            .flatten()
    }

    pub fn cell_for_glyph(&self, ppem: u16, bake: Bake, g: &GlyphRef) -> Option<GlyphInfo> {
        self.cells
            .get(&g.cell_key(ppem, bake))
            .copied()
            .flatten()
    }
    pub fn register_fallback(&mut self, bytes: Vec<u8>, path: &str) -> Option<()> {
        let charmap = unicode_charmap(&bytes)?;
        let ascent_ratio = hhea_ascent_ratio(&bytes).unwrap_or(0.794);
        let sfnt = sfnt::Sfnt::parse(bytes.clone()).map(Arc::new);
        let r = register_font(&mut self.font_system, bytes).ok()?;
        self.fallback_face = Some(self.faces.len());
        self.path_to_face
            .insert(path.to_ascii_lowercase(), self.faces.len());
        self.faces.push(Face {
            id: r.id,
            path: path.to_owned(),
            family: r.family,
            weight: r.weight,
            style: r.style,
            stretch: r.stretch,
            ascent_ratio,
            sfnt,
            charmap,
        });
        Some(())
    }

    /// The one texture every glyph quad samples.
    pub fn sheet_image(&self) -> usize {
        self.sheet.handle()
    }
}

// ── The Myth host owner ──

/// The font engine as the app holds it: one [`TextEngine`] behind one lock, shared with the
/// script VM's synchronous measurer ([`super::AtlasMeasurer`]), plus the per-region ellipsis memo.

pub struct UiFontAtlas {
    engine: Arc<Mutex<TextEngine>>,
    /// Mirrored from the engine each frame, so the extract gate reads it without the lock.
    pub generation: u64,
    /// Per-region ellipsis display strings, the reference's `CGxString+0xf8` cache.
    pub ellipsis: super::EllipsisMemo,
}

/// Font source and sheet state for retaining a laid-out glyph run.
pub struct FontLayoutVersion {
    owner: std::sync::Weak<Mutex<TextEngine>>,
    generation: u64,
    dpi: u32,
    fallback: Option<usize>,
}

impl PartialEq for FontLayoutVersion {
    fn eq(&self, other: &Self) -> bool {
        self.owner.ptr_eq(&other.owner)
            && self.generation == other.generation
            && self.dpi == other.dpi
            && self.fallback == other.fallback
    }
}

impl UiFontAtlas {
    /// Packed glyphs retain their UVs until the owning sheet resets. A newly
    /// registered fallback face can also change a FontString's layout.
    pub fn layout_version(&self) -> FontLayoutVersion {
        let engine = self.lock();
        FontLayoutVersion {
            owner: Arc::downgrade(&self.engine),
            generation: engine.generation,
            dpi: engine.dpi.to_bits(),
            fallback: engine.fallback_face,
        }
    }

    pub fn load(chain: impl Into<Arc<benilla_formats::Chain>>, dpi: f32) -> Option<Self> {
        Some(Self {
            engine: Arc::new(Mutex::new(TextEngine::load(chain, dpi)?)),
            generation: 0,
            ellipsis: super::EllipsisMemo::default(),
        })
    }
    pub fn bind_addon_files(&self, addons: crate::addon_files::AddonFiles) {
        if let Some(source) = self.lock().source.as_mut() {
            source.addons = addons;
        }
    }
    pub fn begin_frame(&mut self, dpi: f32) {
        let (generation, dpi_moved) = {
            let mut e = self.lock();
            let dpi_moved = (e.dpi - dpi).abs() > 1e-6;
            e.dpi = dpi;
            if e.reset_pending {
                e.reset_pending = false;
                e.generation += 1;
                e.stats.resets += 1;
                e.chars.clear();
                e.cells.clear();
                e.sheet.reset();
            }
            (e.generation, dpi_moved)
        };
        if dpi_moved {
            self.ellipsis = super::EllipsisMemo::default();
        }
        self.generation = generation;
    }
    pub fn take_uploads(&mut self) -> (bool, Vec<super::pack::CellUpload>) {
        self.lock().sheet.take_pending()
    }
    pub fn stats(&self) -> serde_json::Value {
        let e = self.lock();
        serde_json::json!({"source":"pinned ui_text", "glyph_cells":e.cells.len(),"chars":e.chars.len(),"generation":e.generation,"faces":e.faces.iter().map(|f|f.path.as_str()).collect::<Vec<_>>(),"sheet_occupancy":e.sheet.occupancy(),"missing_glyphs":e.complained.iter().collect::<String>(),"fallback_glyphs":e.fallback_glyphs.iter().collect::<String>(),"fallback_source":e.fallback_face.map(|i|e.faces[i].path.as_str()),"shared_measure_and_raster":true})
    }
    /// Take the engine lock; release it before anything that can re-enter through the measurer.
    pub fn lock(&self) -> MutexGuard<'_, TextEngine> {
        self.engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The DPI the engine lays out at, which follows the window's at the frame boundary
    /// (`gpu::publish_sheet`): a holder of laid-out glyphs re-lays them when it moves.
    pub fn dpi(&self) -> f32 {
        self.lock().dpi
    }

    /// The shared engine, for the VM's measurer.
    pub fn engine(&self) -> Arc<Mutex<TextEngine>> {
        Arc::clone(&self.engine)
    }

    /// The one texture every glyph draws from, stable for the life of the process, for world-pass
    /// consumers (world label consumers) that bind glyph cells onto 3-D geometry.
    pub fn image(&self) -> usize {
        self.lock().sheet_image()
    }
}

/// Read a font as a face opens it using the bound native profile when present.
fn read_font_bytes(source: &FontSource, path: &str) -> Option<Vec<u8>> {
    let chain = source
        .chain
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    source.addons.read_font(&chain, path)
}

/// A real-font engine for a test, the client faces off the patch chain; `None` without an install
/// or when the chain or a face will not open, and every caller then skips.

/// The client font paths, for tests that name a face.

/// A glyph's ink as its line's last, in physical px, read off the scaled outline: the fallback for
/// a glyph another face shaped, whose tables [`sfnt::Sfnt::glyph`] does not hold. The reference
/// measures a line's last glyph by `ceil(horiBearingX)` plus `out[4]`, the bitmap width plus the
/// outline's growth (`0x5c6b70` → `0x5cb080`, `0x5c6c24`), both stored by the rasterizer
/// (`0x5d1120`: `out[6]` the bearing, `out[4] = out[2] + growth`); the growth is the caller's.
/// FreeType's bitmap spans the outline's control box rounded out, `ceil(xMax) − floor(xMin)`, its
/// bearing is `xMin`, both on the 26.6 grid; a glyph with no ink gets a blank `(ppem + 3) >> 2` px
/// wide (`0x5d11da`) and no bearing. The outline is unhinted, as the reference loads every glyph
/// (`0x5d1300`: both load-flag words carry `FT_LOAD_NO_HINTING`).
fn glyph_ink(swash: &mut SwashCache, fs: &mut FontSystem, key: CacheKey, ppem: u16) -> f32 {
    let blank = f32::from((ppem + 3) >> 2);
    let Some((x0, x1, y0, y1)) = outline_box(swash, fs, key) else {
        return blank;
    };
    let (width, rows) = (x1.ceil() - x0.floor(), y1.ceil() - y0.floor());
    if !(width > 0.0 && rows > 0.0) {
        return blank;
    }
    x0.ceil() + width
}

/// The unhinted outline's control box `(xMin, xMax, yMin, yMax)` in px, on FreeType's 26.6 grid so
/// an edge a float hair past a whole pixel does not round out; `None` with no outline.
fn outline_box(
    swash: &mut SwashCache,
    fs: &mut FontSystem,
    key: CacheKey,
) -> Option<(f32, f32, f32, f32)> {
    let key = CacheKey {
        flags: key.flags | CacheKeyFlags::DISABLE_HINTING,
        ..key
    };
    let commands = swash.get_outline_commands_uncached(fs, key)?;
    let (mut x0, mut x1, mut y0, mut y1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
    for c in commands.iter() {
        let pts = match *c {
            cosmic_text::Command::MoveTo(p) | cosmic_text::Command::LineTo(p) => {
                [Some(p), None, None]
            }
            cosmic_text::Command::QuadTo(a, p) => [Some(a), Some(p), None],
            cosmic_text::Command::CurveTo(a, b, p) => [Some(a), Some(b), Some(p)],
            cosmic_text::Command::Close => [None, None, None],
        };
        for p in pts.into_iter().flatten() {
            (x0, x1) = (x0.min(p.x), x1.max(p.x));
            (y0, y1) = (y0.min(p.y), y1.max(p.y));
        }
    }
    let q = |v: f32| (v * 64.0).round() / 64.0;
    (x0 <= x1).then(|| (q(x0), q(x1), q(y0), q(y1)))
}

/// A raster's first `em` rows, one byte per texel, and how many that is: the reference keeps
/// `min(em, rows)` of a glyph's rows from the top (`0x5d1195`), `em` being the pixel size its face
/// is set to (`0x5ca1b5`, `[CGxFont+0x24c]`), which here is the ppem the raster was made at.
fn em_rows(mut texels: Vec<u8>, w: u32, h: u32, em: u16) -> (Vec<u8>, u32) {
    let rows = h.min(u32::from(em));
    texels.truncate((w * rows) as usize);
    (texels, rows)
}

/// A baked cell's texels, owned until the sheet copies them ([`Cell`]).
enum OwnedCell {
    Coverage(Vec<u8>),
    Rgba(Vec<u8>),
}

impl OwnedCell {
    fn as_cell(&self) -> Cell<'_> {
        match self {
            OwnedCell::Coverage(c) => Cell::Coverage(c),
            OwnedCell::Rgba(c) => Cell::Rgba(c),
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires original client fonts (MYTH_WOW_DATA)"]
fn warm_glyphs_keep_the_sheet_and_materialize_new_bakes() {
    let data = std::env::var_os("MYTH_WOW_DATA").expect("set MYTH_WOW_DATA");
    let chain = benilla_formats::Chain::open(std::path::Path::new(&data)).unwrap();
    let mut atlas = UiFontAtlas::load(chain, 1.).unwrap();
    let text = "Atlas Atlas";
    let mut run = |legacy: bool| {
        let mut recorded = Vec::new();
        for bake in [Bake::default(), Bake { radius: 2, mono: true }] {
            let ensure = |atlas: &UiFontAtlas| {
                let mut e = atlas.lock();
                let face = e.default_face;
                e.ensure_metrics(face, 14, text);
                if legacy {
                    // Previously every known character copied its glyphs and checked each cell.
                    for ch in text.chars() {
                        let glyphs = e.char_cell(face, 14, ch).unwrap().glyphs.clone();
                        for g in &glyphs {
                            e.ensure_cell(14, bake, g);
                        }
                    }
                } else {
                    e.ensure_str(face, 14, bake, text);
                }
            };
            ensure(&atlas);
            let (_, cells) = atlas.take_uploads();
            assert_eq!(cells.len(), 5, "A, t, l, a, and s each need ink in this bake");
            recorded.extend(cells.into_iter().map(|c| (c.x, c.y, c.w, c.h, c.rgba)));
            ensure(&atlas);
            assert!(atlas.take_uploads().1.is_empty());
        }
        let version = atlas.layout_version();
        atlas.lock().reset_pending = true;
        atlas.begin_frame(1.);
        assert!(version != atlas.layout_version());
        recorded
    };
    let previous = run(true);
    assert!(previous == run(false), "warm lookups changed atlas placement or texels");
}
