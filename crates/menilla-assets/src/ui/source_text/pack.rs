//! The glyph cache's texture: one shelf-packed sheet, and the sub-rect uploads that carry each new
//! cell to the GPU. The sheet is append-only and a UV normalizes against its fixed side, because
//! UVs are copied where this module cannot reach, into the nameplate meshes' `ATTRIBUTE_UV_0`
//! (world label consumers) that persist on the GPU.
//!
//! Cells go up as sub-rect `RenderQueue::write_texture` writes, so the texture's identity never
//! changes. `Assets::get_mut` must never touch the sheet: in Bevy 0.18.1 a modified `Image` is
//! re-prepared into a new, blank `wgpu::Texture`, since the sheet keeps no CPU-side bytes, and every
//! cell would be lost.
//!
//! Deviation: one sheet, where the reference keeps up to 8 pages per font (`[CGxFont+0x18c]`),
//! because a nameplate bakes its glyphs into one mesh with one material, which a page would split.
//! When it fills, [`Sheet::reset`] drops every cell at once, the only event that moves a UV.

use crate::ui::source_text::Rect;

/// The sheet's side in physical texels: 2048² RGBA8 is 16 MB of VRAM, allocated on the first glyph
/// and never reallocated. `WOW_GLYPH_CACHE=1` reports how full it runs.
pub const SHEET_SIZE: u32 = 2048;

/// Texels between cells, holding each cell's transparent [`frame`]; one is enough, as a quad's edge
/// pixel samples under half a texel outside its cell at any magnification.
const PAD: u32 = 1;

/// A 4-bit channel as the GPU widens it to 8 bits (`n / 15`): the reference's glyph pages are
/// ARGB4444 (`0x5cf4d0`), so every texel channel it bakes is one of these 16 values.
pub const fn widen4(n: u8) -> u8 {
    n * 17
}

/// A cell's texel payload, in the two shapes the rasterizer produces.
pub enum Cell<'a> {
    /// One byte per texel: coverage, expanded to white at its top 4 bits as alpha, the plain bake's
    /// `(coverage << 8) | 0x0fff` texel (`0x5cf298`); the vertex color supplies the ink.
    Coverage(&'a [u8]),
    /// Four bytes per texel, straight alpha, already 4-bit exact: a baked cell, taken verbatim.
    Rgba(&'a [u8]),
}

/// One cell's texels, waiting for the render world to write them into the sheet.
pub struct CellUpload {
    pub image: usize,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// The glyph sheet: one texture, a shelf cursor, and the pending uploads.
pub struct Sheet {
    /// Reserved up front: the engine allocating cells sits behind the lock the script VM reaches
    /// into mid-tick, and can never hold `Assets<Image>`.
    handle: usize,
    /// Whether the `Image` asset exists yet. Announced once, on the first cell.
    created: bool,
    announce: bool,
    /// Left edge of the next cell on the current shelf.
    cursor_x: u32,
    /// Top edge of the current shelf.
    cursor_y: u32,
    /// Tallest cell placed on the current shelf.
    row_h: u32,
    uploads: Vec<CellUpload>,
}

/// Wrap a cell's texels in the transparent frame it owns: one texel each side carrying the cell's
/// edge colour at alpha 0, clipped at the sheet's edge, where `ClampToEdge` repeats the cell's own.
/// A magnified quad samples up to half a texel past its cell and [`Sheet::reset`] repacks without
/// erasing, so an unowned gap would draw old ink as a faint box around the letter. The edge colour,
/// not black, keeps straight-alpha filtering from darkening the glyph's edge. Neighbours share one
/// gap texel; the later frame wins, both at alpha 0.
fn frame(x: u32, y: u32, w: u32, h: u32, rgba: &[u8]) -> (u32, u32, u32, u32, Vec<u8>) {
    let (fx, fy) = (x.saturating_sub(1), y.saturating_sub(1));
    let (fw, fh) = (
        (x + w + 1).min(SHEET_SIZE) - fx,
        (y + h + 1).min(SHEET_SIZE) - fy,
    );
    let mut out = vec![0u8; (fw * fh * 4) as usize];
    for row in 0..fh {
        let ty = fy + row;
        let sy = ty.clamp(y, y + h - 1) - y;
        for col in 0..fw {
            let tx = fx + col;
            let sx = tx.clamp(x, x + w - 1) - x;
            let si = ((sy * w + sx) * 4) as usize;
            let di = ((row * fw + col) * 4) as usize;
            out[di..di + 3].copy_from_slice(&rgba[si..si + 3]);
            let inside = tx >= x && tx < x + w && ty >= y && ty < y + h;
            out[di + 3] = if inside { rgba[si + 3] } else { 0 };
        }
    }
    (fx, fy, fw, fh, out)
}

impl Sheet {
    /// Reserve the handle; no texels or `Image` asset exist until a cell lands.
    pub fn new() -> Self {
        Self {
            handle: 0,
            created: false,
            announce: false,
            cursor_x: 0,
            cursor_y: 0,
            row_h: 0,
            uploads: Vec::new(),
        }
    }

    /// The texture every glyph quad samples.
    pub fn handle(&self) -> usize {
        self.handle
    }

    /// Place one cell and queue its texels with their [`frame`]; the UV is the inner rect. `None`
    /// means the sheet is full or the cell can never fit: the caller asks for a reset, and the
    /// glyph is missing for at most one frame.
    pub fn alloc(&mut self, w: u32, h: u32, cell: &Cell<'_>) -> Option<Rect> {
        if w == 0 || h == 0 || w > SHEET_SIZE || h > SHEET_SIZE {
            return None; // a zero-ink glyph (a space), or a cell bigger than the whole sheet
        }
        // Walked on a copy of the cursor and committed only on success, so a cell too tall for the
        // rest of the sheet leaves the open shelf to smaller cells.
        let (mut x, mut y, mut row_h) = (self.cursor_x, self.cursor_y, self.row_h);
        if x + w > SHEET_SIZE {
            x = 0; // next shelf
            y += row_h + PAD;
            row_h = 0;
        }
        if y + h > SHEET_SIZE {
            return None;
        }
        self.cursor_x = x + w + PAD;
        self.cursor_y = y;
        self.row_h = row_h.max(h);

        let rgba = match cell {
            Cell::Coverage(cov) => {
                let mut out = vec![255u8; (w * h * 4) as usize];
                for (i, &a) in cov.iter().enumerate().take((w * h) as usize) {
                    out[i * 4 + 3] = widen4(a >> 4);
                }
                out
            }
            Cell::Rgba(rgba) => rgba[..(w * h * 4) as usize].to_vec(),
        };
        if !self.created {
            self.created = true;
            self.announce = true;
        }
        let (fx, fy, fw, fh, framed) = frame(x, y, w, h, &rgba);
        self.uploads.push(CellUpload {
            image: self.handle,
            x: fx,
            y: fy,
            w: fw,
            h: fh,
            rgba: framed,
        });
        // Normalized against the fixed side, so a cached UV stays valid for the texture's life.
        let s = SHEET_SIZE as f32;
        Some(Rect::new(
            x as f32 / s,
            y as f32 / s,
            (x + w) as f32 / s,
            (y + h) as f32 / s,
        ))
    }

    /// Take whether the `Image` asset still has to be created, and the cells waiting to be written.
    pub fn take_pending(&mut self) -> (bool, Vec<CellUpload>) {
        (
            std::mem::take(&mut self.announce),
            std::mem::take(&mut self.uploads),
        )
    }

    /// Free every shelf. The texture, its handle and its texels survive, so a quad emitted before
    /// the reset draws until it is re-emitted; the caller bumps the engine's generation. The next
    /// packing lands on the old ink, which is why each cell writes its own [`frame`].
    pub fn reset(&mut self) {
        self.cursor_x = 0;
        self.cursor_y = 0;
        self.row_h = 0;
    }

    /// A queued texel's alpha, the last upload covering it winning, as the GPU write order does;
    /// `None` once the frame boundary has taken it, or where no cell was written.

    /// `(texels committed, texels available)`, committed counting whole shelves with their padding
    /// and slack.
    pub fn occupancy(&self) -> (u64, u64) {
        let used = u64::from(self.cursor_y) * u64::from(SHEET_SIZE)
            + u64::from(self.cursor_x) * u64::from(self.row_h);
        (used, u64::from(SHEET_SIZE) * u64::from(SHEET_SIZE))
    }
}
