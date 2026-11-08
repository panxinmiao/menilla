//! Full stock cursor pictures. The native host owns mode/device policy; this
//! output owns decoded install pictures, the window-local OS cursor and the
//! identical source-UI capture draw. No egui or second fullscreen pass.
use benilla_formats::{Chain, LooseIndex};
use benilla_ui::script::{BlendMode, UiScript};
use menilla_assets::ui::{Draw, FULL_UV, RenderData, TexturePixels};
use myth::app::Window;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::Arc,
};

pub const STEMS: &[&str] = &[
    "Point",
    "Attack",
    "UnableAttack",
    "Speak",
    "UnableSpeak",
    "Pickup",
    "UnablePickup",
    "LootAll",
    "UnableLootAll",
    "Interact",
    "UnableInteract",
    "Buy",
    "UnableBuy",
    "Inspect",
    "UnableInspect",
    "Trainer",
    "UnableTrainer",
    "Taxi",
    "UnableTaxi",
    "Skin",
    "UnableSkin",
    "Repair",
    "Mail",
    "UnableMail",
    "Mine",
    "UnableMine",
    "GatherHerbs",
    "UnableGatherHerbs",
    "PickLock",
    "Cast",
    "UnableCast",
];
struct Picture {
    size: [usize; 2],
    rgba: Vec<u8>,
}

pub struct StockCursor {
    chain: Arc<Chain>,
    loose: Arc<LooseIndex>,
    images: BTreeMap<String, Picture>,
    failed: HashSet<String>,
    current: Option<String>,
    position: Option<[f32; 2]>,
    focused: bool,
    hidden: bool,
    software: bool,
    last_visible: Option<bool>,
    #[cfg(windows)]
    native: Option<super::native_windows::NativeCursors>,
    #[cfg(windows)]
    native_key: Option<String>,
    #[cfg(windows)]
    native_attempted: bool,
}
impl StockCursor {
    pub fn new(chain: Arc<Chain>, data: &Path) -> Self {
        let mut output = Self {
            chain,
            loose: Arc::new(LooseIndex::build(data.parent(), data)),
            images: BTreeMap::new(),
            failed: HashSet::new(),
            current: None,
            position: None,
            focused: true,
            hidden: false,
            software: true,
            last_visible: None,
            #[cfg(windows)]
            native: None,
            #[cfg(windows)]
            native_key: None,
            #[cfg(windows)]
            native_attempted: false,
        };
        for stem in STEMS {
            let path = format!(r"Interface\Cursor\{stem}.blp");
            output.load(stem, &path, false, false);
        }
        output.current = output.images.contains_key("Point").then(|| "Point".into());
        output
    }
    fn rgba(&self, path: &str) -> Option<Picture> {
        decode_rgba(&self.chain, &self.loose, path)
    }
    pub fn size_probe(&self) -> Box<benilla_ui::script::TextureSizeFn> {
        let (chain, loose) = (self.chain.clone(), self.loose.clone());
        Box::new(move |path| {
            decode_rgba(&chain, &loose, path).map(|p| (p.size[0] as u32, p.size[1] as u32))
        })
    }
    fn load(&mut self, key: &str, path: &str, payload: bool, custom: bool) -> bool {
        if self.images.contains_key(key) {
            return true;
        }
        if self.failed.contains(key) {
            return false;
        }
        let image = self.rgba(path).and_then(|mut image| {
            if payload {
                image.rgba = super::payload::opaque_payload(
                    image.size[0] as u32,
                    image.size[1] as u32,
                    &image.rgba,
                );
                image.size = [32, 32];
            }
            if custom && image.size != [32, 32]
                || !payload && (image.size[0] > 256 || image.size[1] > 256)
            {
                return None;
            }
            Some(image)
        });
        if let Some(image) = image {
            self.images.insert(key.into(), image);
            true
        } else {
            self.failed.insert(key.into());
            false
        }
    }
}
fn decode_rgba(chain: &Chain, loose: &LooseIndex, path: &str) -> Option<Picture> {
    // file_texture_rgba's three-letter extension replacement, BLP only.
    let mut stem = path.replace('/', "\\");
    if stem.len() >= 4 && stem.as_bytes()[stem.len() - 4] == b'.' {
        stem.truncate(stem.len() - 4);
    }
    let path = format!("{stem}.blp");
    let bytes = if let Some(file) = loose.get(&path) {
        file.read()?
    } else {
        chain.read(&path).ok()?
    };
    let decoded = benilla_blp::decode(&bytes).ok()?;
    let mip = decoded.mips.first()?;
    let (w, h) = (mip.width as usize, mip.height as usize);
    if w == 0 || h == 0 || w > 4096 || h > 4096 || mip.rgba.len() != w * h * 4 {
        return None;
    }
    Some(Picture {
        size: [w, h],
        rgba: mip.rgba.clone(),
    })
}
impl StockCursor {
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        &mut self,
        script: Option<&UiScript>,
        stem: &str,
        custom: &str,
        covered: bool,
        position: Option<[f32; 2]>,
        focused: bool,
        hidden: bool,
    ) {
        self.position = position;
        self.focused = focused;
        self.hidden = hidden;
        let payload = script.and_then(|s| super::payload::payload_icon(s, covered));
        let payload = payload.and_then(|path| {
            let key = format!("payload:{path}");
            self.load(&key, &path, true, false).then_some(key)
        });
        let custom = (stem == "Custom" && !covered)
            .then(|| {
                let key = format!("custom:{custom}");
                self.load(&key, custom, false, true).then_some(key)
            })
            .flatten();
        self.current = payload.or(custom).or_else(|| {
            [stem, stem.trim_start_matches("Unable"), "Point"]
                .into_iter()
                .find(|key| self.images.contains_key(*key))
                .map(str::to_owned)
        });
    }
    /// Called on the real window thread after mouselook's grab/release. OS
    /// visibility follows the one PointerDevice flag, while focus returns the
    /// pointer to the OS. Headless rendering never creates a native handle.
    pub fn window(&mut self, window: &dyn Window) {
        let Some(window) = window.as_any().downcast_ref::<winit::window::Window>() else {
            return;
        };
        #[cfg(windows)]
        {
            if !self.native_attempted {
                self.native_attempted = true;
                if let Some(point) = self.images.get("Point") {
                    self.native = super::native_windows::NativeCursors::new(
                        window,
                        &[(super::CursorKind::Point, point.size, point.rgba.clone())],
                    )
                    .ok();
                }
            }
            self.software = self.native.is_none();
            if let Some(native) = &mut self.native {
                if self.focused && self.position.is_some() && !self.hidden {
                    if let Some(key) = &self.current {
                        if self.native_key.as_ref() != Some(key) {
                            if let Some(image) = self.images.get(key) {
                                if native.select_pixels(image.size, &image.rgba).is_ok() {
                                    self.native_key = Some(key.clone());
                                }
                            }
                        }
                        if self.native_key.as_ref() == Some(key) {
                            native.resume_pixels();
                            self.software = false;
                        } else {
                            self.software = true;
                        }
                    }
                } else {
                    native.suspend();
                }
            }
        }
        let inside = self.focused && self.position.is_some();
        let visible = !inside || (!self.hidden && !(self.software && self.current.is_some()));
        if self.last_visible != Some(visible) {
            window.set_cursor_visible(visible);
            self.last_visible = Some(visible);
        }
    }
    /// Prepare the host-owned quad for the source UI's wire-time append. Keep
    /// both texture prefixes identical: later source texture insertions share IDs.
    pub fn prepare_ui_draw(
        &self,
        textures: &mut Vec<TexturePixels>,
        ids: &mut HashMap<String, usize>,
        render: &mut RenderData,
        size: (u32, u32),
    ) -> Option<Draw> {
        if let Some((key, image, position)) = self.software_picture() {
            let cache_key = format!("menilla-native-cursor:{key}");
            let index = if let Some(&id) = ids.get(&cache_key) {
                id
            } else {
                let id = textures.len();
                textures.push(TexturePixels {
                    wrap: false,
                    width: image.size[0] as u32,
                    height: image.size[1] as u32,
                    rgba: image.rgba.clone(),
                });
                ids.insert(cache_key, id);
                id
            };
            Self::sync_textures(textures, render);
            return Some(cursor_quad(index, image.size, position, size));
        }
        None
    }
    /// The cover owns a separate texture prefix and has no source-UI ID map.
    pub fn append_cover(
        &self,
        textures: &mut Vec<TexturePixels>,
        ids: &mut HashMap<String, usize>,
        render: &mut RenderData,
        size: (u32, u32),
    ) {
        let draw = self.prepare_ui_draw(textures, ids, render, size);
        render.set_pointer_draw(draw);
    }
    fn sync_textures(textures: &[TexturePixels], render: &mut RenderData) {
        for image in &textures[render.textures.len()..] {
            render.textures.push(TexturePixels {
                wrap: image.wrap,
                width: image.width,
                height: image.height,
                rgba: image.rgba.clone(),
            });
        }
    }
    fn software_picture(&self) -> Option<(&str, &Picture, [f32; 2])> {
        if !self.software || !self.focused || self.hidden {
            return None;
        }
        let position = self.position?;
        let key = self.current.as_deref()?;
        Some((key, self.images.get(key)?, position))
    }
    pub fn selected_key(&self) -> Option<&str> {
        self.current.as_deref()
    }
    pub fn picture(&self, key: &str) -> Option<([usize; 2], &[u8])> {
        self.images
            .get(key)
            .map(|image| (image.size, image.rgba.as_slice()))
    }
}
fn cursor_quad(texture: usize, extent: [usize; 2], p: [f32; 2], size: (u32, u32)) -> Draw {
    let (x, y, w, h) = (p[0], p[1], extent[0] as f32, extent[1] as f32);
    Draw {
        corners: [[x, y], [x + w, y], [x + w, y + h], [x, y + h]],
        uv: FULL_UV,
        colors: [[1.; 4]; 4],
        texture,
        blend: BlendMode::Blend,
        circular: false,
        desaturated: false,
        clip: [0., 0., size.0 as f32, size.1 as f32],
        circle_rect: None,
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
