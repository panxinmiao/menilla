//! Myth output for the original payload cursor (`benilla-app/src/cursor.rs`).
//! Keep the source payload selection, 32px opaque box-filter picture and (0,0)
//! hotspot; software output also makes the real held cursor visible in captures.
use super::*;
use benilla_ui::script::{CursorPayload, UiScript};

#[cfg(test)]
mod tests;

pub(super) fn payload_icon(script: &UiScript, covered: bool) -> Option<String> {
    if covered {
        return None;
    }
    match script.cursor_payload()? {
        CursorPayload::Item(i) => i.texture,
        CursorPayload::Spell(s) => s.texture,
        CursorPayload::Action(a) => a.texture,
        CursorPayload::Macro(m) => m.texture,
        CursorPayload::PetAction(p) => p.texture,
        CursorPayload::StablePet(p) => Some(p.texture),
        CursorPayload::Money(m) => {
            Some(benilla_ui::script::coin_icon(i64::from(m.copper)).to_owned())
        }
        CursorPayload::Merchant(m) => m.texture,
        CursorPayload::Ammo(a) => a.texture,
    }
}

// Same box-downsample and opaque alpha as the source payload cursor's 0x523840.
fn decode_payload(chain: &Chain, path: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    let path = if path.to_ascii_lowercase().ends_with(".blp") {
        path.to_owned()
    } else {
        format!("{path}.blp")
    };
    let decoded = benilla_blp::decode(&chain.read(&path)?)?;
    let mip = decoded
        .mips
        .first()
        .ok_or("empty payload cursor mip chain")?;
    let (w, h) = (mip.width, mip.height);
    if w == 0 || h == 0 || mip.rgba.len() != (w as usize) * (h as usize) * 4 {
        return Err("invalid payload cursor dimensions".into());
    }
    Ok(opaque_payload(w, h, &mip.rgba))
}

pub(super) fn opaque_payload(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 32 * 32 * 4];
    for oy in 0..32u32 {
        for ox in 0..32u32 {
            let (x0, y0) = (ox * w / 32, oy * h / 32);
            let (x1, y1) = (
                (((ox + 1) * w / 32).max(x0 + 1)).min(w),
                (((oy + 1) * h / 32).max(y0 + 1)).min(h),
            );
            let mut sum = [0u32; 4];
            let mut n = 0;
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = ((y * w + x) * 4) as usize;
                    for (c, s) in sum.iter_mut().enumerate() {
                        *s += u32::from(rgba[i + c]);
                    }
                    n += 1;
                }
            }
            let at = ((oy * 32 + ox) * 4) as usize;
            for c in 0..3 {
                out[at + c] = (sum[c] / n) as u8;
            }
            out[at + 3] = 255;
        }
    }
    out
}

impl CursorPictures {
    /// Call after the regular cursor selection and before `finish_frame`. Only
    /// the VM's real payload is drawn; no item ownership or input is changed.
    pub fn draw_payload(
        &mut self,
        ctx: &egui::Context,
        script: &UiScript,
        position: Option<[f32; 2]>,
        focused: bool,
        looking: bool,
        covered: bool,
    ) -> bool {
        self.draw_payload_sized(ctx, script, position, focused, looking, covered, [32., 32.])
    }

    /// The same source picture and hotspot at an explicit physical extent.
    /// Consumers may match a scaled interface without replacing the source
    /// decoder or cursor lifecycle. `draw_payload` retains the original 32px.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_payload_sized(
        &mut self,
        ctx: &egui::Context,
        script: &UiScript,
        position: Option<[f32; 2]>,
        focused: bool,
        looking: bool,
        covered: bool,
        extent_px: [f32; 2],
    ) -> bool {
        // Capture hosts need not draw a base cursor first. A cleared payload
        // must therefore clear last frame's diagnostic/output selection too.
        if self.frame_display == Display::Payload {
            self.frame_display = Display::Native;
        }
        if !focused
            || looking
            || position.is_none()
            || extent_px
                .iter()
                .any(|side| !side.is_finite() || *side <= 0.)
        {
            return false;
        }
        let Some(path) = payload_icon(script, covered) else {
            return false;
        };
        if !self.payload_images.contains_key(&path) && !self.payload_failures.contains(&path) {
            let pixels = self
                .payload_chain
                .as_ref()
                .ok_or_else(|| "payload cursor archive unavailable".into())
                .and_then(|chain| decode_payload(chain, &path));
            match pixels {
                Ok(rgba) => {
                    self.payload_images.insert(
                        path.clone(),
                        ctx.load_texture(
                            format!("source-payload-cursor:{path}"),
                            egui::ColorImage::from_rgba_unmultiplied([32, 32], &rgba),
                            egui::TextureOptions::LINEAR,
                        ),
                    );
                }
                Err(error) => {
                    self.payload_failures.insert(path.clone());
                    eprintln!("source held cursor {path} unavailable: {error}");
                }
            }
        }
        let Some(texture) = self.payload_images.get(&path) else {
            return false;
        };
        let scale = ctx.pixels_per_point().max(0.01);
        let position = position.unwrap();
        let rect = egui::Rect::from_min_size(
            egui::pos2(position[0] / scale, position[1] / scale),
            egui::vec2(extent_px[0] / scale, extent_px[1] / scale),
        );
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Debug,
            egui::Id::new("source-held-cursor"),
        ))
        .image(
            texture.id(),
            rect,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
            egui::Color32::WHITE,
        );
        self.position = Some(position);
        self.focused = focused;
        self.frame_display = Display::Payload;
        self.suspend_native();
        ctx.set_cursor_icon(egui::CursorIcon::None);
        true
    }
    pub fn payload_active(&self) -> bool {
        self.frame_display == Display::Payload
    }
}
