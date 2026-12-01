//! Source cursor pictures/hotspot and Myth platform output; the host selects its verbs.
mod capture;
#[cfg(target_os = "macos")]
mod native_macos;
#[cfg(windows)]
mod native_windows;
mod payload;
pub mod stock;
pub use crate::runtime::source_input::CursorKind;
use benilla_formats::Chain;
pub use capture::{CaptureState, CursorCapture};
use myth::{app::Window, egui::egui};
use std::{collections::BTreeMap, error::Error, path::Path};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Display {
    Native,
    Hidden,
    Software(CursorKind),
    Payload,
}

fn display(
    focused: bool,
    inside: bool,
    dragging: bool,
    kind: CursorKind,
    available: impl Fn(CursorKind) -> bool,
) -> Display {
    if !focused || !inside {
        return Display::Native;
    }
    if dragging {
        return Display::Hidden;
    }
    if available(kind) {
        Display::Software(kind)
    } else if available(CursorKind::Point) {
        Display::Software(CursorKind::Point)
    } else {
        Display::Native
    }
}

pub struct CursorPictures {
    images: BTreeMap<CursorKind, egui::TextureHandle>,
    payload_chain: Option<Chain>,
    payload_images: BTreeMap<String, egui::TextureHandle>,
    payload_failures: std::collections::HashSet<String>,
    #[cfg(windows)]
    native: Option<native_windows::NativeCursors>,
    position: Option<[f32; 2]>,
    focused: bool,
    frame_display: Display,
}
impl CursorPictures {
    fn empty() -> Self {
        Self {
            images: BTreeMap::new(),
            payload_chain: None,
            payload_images: BTreeMap::new(),
            payload_failures: Default::default(),
            #[cfg(windows)]
            native: None,
            position: None,
            focused: true,
            frame_display: Display::Native,
        }
    }
    /// A headless surface uses the same held-payload decoder without creating
    /// an OS cursor or requiring a window handle.
    pub fn for_capture(data: &Path) -> Self {
        let mut pictures = Self::empty();
        match Chain::open(data) {
            Ok(chain) => pictures.payload_chain = Some(chain),
            Err(error) => eprintln!("source payload cursor archive unavailable: {error}"),
        }
        pictures
    }
    pub fn new(
        ctx: &egui::Context,
        data: &Path,
        window: &dyn Window,
        kinds: &[CursorKind],
    ) -> Self {
        let mut pictures = Self::empty();
        #[cfg(windows)]
        let mut native_pixels = Vec::new();
        match Chain::open(data) {
            Ok(chain) => {
                for &kind in kinds {
                    match decode_pixels(&chain, kind) {
                        Ok((size, rgba)) => {
                            pictures.images.insert(
                                kind,
                                ctx.load_texture(
                                    format!("source-cursor:{}", kind.stem()),
                                    egui::ColorImage::from_rgba_unmultiplied(size, &rgba),
                                    egui::TextureOptions::LINEAR,
                                ),
                            );
                            #[cfg(windows)]
                            native_pixels.push((kind, size, rgba));
                        }
                        Err(error) => {
                            eprintln!("source cursor {} unavailable: {error}", kind.stem())
                        }
                    }
                }
                pictures.payload_chain = Some(chain);
            }
            Err(error) => eprintln!("source cursor archive unavailable: {error}"),
        }
        #[cfg(windows)]
        if let Some(native_window) = window.as_any().downcast_ref::<winit::window::Window>() {
            match native_windows::NativeCursors::new(native_window, &native_pixels) {
                Ok(native) => {
                    pictures.native = Some(native);
                    println!("source_cursor_backend=windows-native");
                }
                Err(error) => {
                    eprintln!("native cursor unavailable; using software fallback: {error}")
                }
            }
        }
        #[cfg(not(windows))]
        let _ = window;
        pictures
    }
    pub fn draw(
        &mut self,
        ctx: &egui::Context,
        position: Option<[f32; 2]>,
        focused: bool,
        looking: bool,
        kind: CursorKind,
    ) {
        self.position = position;
        self.focused = focused;
        let scale = ctx.pixels_per_point().max(0.01);
        let point = position.map(|p| egui::pos2(p[0] / scale, p[1] / scale));
        self.frame_display = display(focused, point.is_some(), looking, kind, |k| {
            self.images.contains_key(&k)
        });
        match self.frame_display {
            Display::Software(kind) => {
                if self.native_available(kind) {
                    ctx.set_cursor_icon(egui::CursorIcon::Default);
                    return;
                }
                let texture = &self.images[&kind];
                let rect = egui::Rect::from_min_size(
                    point.expect("software cursor has a position"),
                    texture.size_vec2() / scale,
                );
                ctx.layer_painter(egui::LayerId::new(
                    egui::Order::Tooltip,
                    egui::Id::new("wow-cursor"),
                ))
                .image(
                    texture.id(),
                    rect,
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                    egui::Color32::WHITE,
                );
                ctx.set_cursor_icon(egui::CursorIcon::None);
            }
            Display::Hidden | Display::Payload => ctx.set_cursor_icon(egui::CursorIcon::None),
            Display::Native => ctx.set_cursor_icon(egui::CursorIcon::Default),
        }
    }
    pub fn restore(&self, window: &dyn Window) {
        self.suspend_native();
        window.set_cursor_visible(true);
        window.set_cursor_icon(myth::app::CursorIcon::Default);
    }
    pub fn finish_frame(&self, window: &dyn Window) {
        if self.frame_display == Display::Native || !self.focused || self.position.is_none() {
            self.restore(window);
        } else if let Display::Software(kind) = self.frame_display {
            #[cfg(windows)]
            if let Some(native) = self.native.as_ref().filter(|n| n.available(kind)) {
                window.set_cursor_visible(true);
                native.select(kind);
                return;
            }
            #[cfg(not(windows))]
            let _ = kind;
            self.suspend_native();
            window.set_cursor_visible(false);
        } else {
            self.suspend_native();
            window.set_cursor_visible(false);
        }
    }
    fn native_available(&self, kind: CursorKind) -> bool {
        #[cfg(windows)]
        {
            self.native.as_ref().is_some_and(|n| n.available(kind))
        }
        #[cfg(not(windows))]
        {
            let _ = kind;
            false
        }
    }
    fn suspend_native(&self) {
        #[cfg(windows)]
        if let Some(native) = &self.native {
            native.suspend();
        }
    }
}
pub fn decode_pixels(
    chain: &Chain,
    kind: CursorKind,
) -> Result<([usize; 2], Vec<u8>), Box<dyn Error>> {
    let bytes = chain.read(&format!("Interface\\Cursor\\{}.blp", kind.stem()))?;
    let decoded = benilla_blp::decode(&bytes)?;
    let mip = decoded.mips.first().ok_or("empty cursor mip chain")?;
    if mip.width == 0 || mip.height == 0 || mip.width > 256 || mip.height > 256 {
        return Err("invalid cursor dimensions".into());
    }
    Ok(([mip.width as usize, mip.height as usize], mip.rgba.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lifecycle_never_hides_an_unfocused_or_missing_cursor() {
        assert_eq!(
            display(false, true, true, CursorKind::Attack, |_| true),
            Display::Native
        );
        assert_eq!(
            display(true, false, true, CursorKind::Attack, |_| true),
            Display::Native
        );
        assert_eq!(
            display(true, true, false, CursorKind::Attack, |_| false),
            Display::Native
        );
        assert_eq!(
            display(true, true, false, CursorKind::Attack, |k| k
                == CursorKind::Point),
            Display::Software(CursorKind::Point)
        );
        assert_eq!(
            display(true, true, true, CursorKind::Point, |_| true),
            Display::Hidden
        );
    }
}
