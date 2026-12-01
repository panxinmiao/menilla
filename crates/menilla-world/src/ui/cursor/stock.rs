//! Full stock cursor pictures. The native host owns mode/device policy; this
//! output owns decoded install pictures, the window-local OS cursor and the
//! identical source-UI capture draw. No egui or second fullscreen pass.
use benilla_formats::{Chain, LooseIndex, LooseIndexCell};
use benilla_ui::script::{BlendMode, UiScript};
use menilla_assets::{
    addon_files::AddonFiles,
    ui::{Draw, FULL_UV, RenderData, TexturePixels},
};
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

/// The source picture open (0x449610) shared by synchronous SetCursor and output.
#[derive(Clone)]
pub struct CursorFiles {
    chain: Arc<Chain>,
    install: Arc<LooseIndexCell>,
    addons: AddonFiles,
}
impl CursorFiles {
    pub fn new(chain: Arc<Chain>, data: &Path, addons: AddonFiles) -> Self {
        let data = data.to_owned();
        let install = Arc::new(LooseIndexCell::new(move || {
            LooseIndex::build(data.parent(), &data)
        }));
        Self {
            chain,
            install,
            addons,
        }
    }

    pub fn size_probe(&self) -> Box<benilla_ui::script::TextureSizeFn> {
        let files = self.clone();
        Box::new(move |path| {
            files
                .decode(path)
                .map(|picture| (picture.size[0] as u32, picture.size[1] as u32))
        })
    }

    fn decode(&self, path: &str) -> Option<Picture> {
        // A forward slash bypasses the loose index (0x647f37).
        let archive_only = path.contains('/');
        let mut stem = path.replace('/', "\\");
        if stem.len() >= 4 && stem.as_bytes()[stem.len() - 4] == b'.' {
            stem.truncate(stem.len() - 4);
        }
        let path = format!("{stem}.blp");
        let bytes = if archive_only {
            self.chain.read(&path).ok()?
        } else if AddonFiles::is_addon_path(&path) {
            self.addons.read(&self.chain, &path).ok()?
        } else if let Some(file) = self.install.get().get(&path) {
            file.read()?
        } else {
            self.chain.read(&path).ok()?
        };
        let decoded = benilla_blp::decode(&bytes).ok()?;
        let mip = decoded.mips.into_iter().next()?;
        let (w, h) = (mip.width as usize, mip.height as usize);
        if w == 0 || h == 0 || w > 4096 || h > 4096 || mip.rgba.len() != w * h * 4 {
            return None;
        }
        Some(Picture {
            size: [w, h],
            rgba: mip.rgba,
        })
    }
}

pub struct StockCursor {
    files: CursorFiles,
    images: BTreeMap<String, Picture>,
    failed: HashSet<String>,
    current: Option<String>,
    position: Option<[f32; 2]>,
    focused: bool,
    hidden: bool,
    software: bool,
    last_visible: Option<bool>,
    #[cfg(target_os = "macos")]
    native_macos: Option<super::native_macos::NativeCursors>,
    #[cfg(windows)]
    native: Option<super::native_windows::NativeCursors>,
    #[cfg(windows)]
    native_key: Option<String>,
    #[cfg(windows)]
    native_attempted: bool,
}
impl StockCursor {
    pub fn new(files: CursorFiles) -> Self {
        let mut output = Self {
            files,
            images: BTreeMap::new(),
            failed: HashSet::new(),
            current: None,
            position: None,
            focused: true,
            hidden: false,
            software: true,
            last_visible: None,
            #[cfg(target_os = "macos")]
            native_macos: None,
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
    fn load(&mut self, key: &str, path: &str, payload: bool, custom: bool) -> bool {
        if self.images.contains_key(key) {
            return true;
        }
        if self.failed.contains(key) {
            return false;
        }
        let image = self.files.decode(path).and_then(|mut image| {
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
        let inside = self.focused && self.position.is_some();
        #[cfg(target_os = "macos")]
        {
            if self.native_macos.is_none() {
                self.native_macos = super::native_macos::NativeCursors::new(window);
            }
            if let Some(native) = &mut self.native_macos {
                let picture = self.current.as_deref().and_then(|key| {
                    self.images.get(key).map(|image| (key, image.size, image.rgba.as_slice()))
                });
                self.software = native.present(inside, self.hidden, picture);
                return;
            }
        }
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
        let visible = !inside || (!self.hidden && !(self.software && self.current.is_some()));
        if self.last_visible != Some(visible) {
            window.set_cursor_visible(visible);
            self.last_visible = Some(visible);
        }
    }
    /// Prepare the quad and its source texture ID before the paint is captured.
    pub fn prepare_source_draw(
        &self,
        textures: &mut Vec<TexturePixels>,
        ids: &mut HashMap<String, usize>,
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
            return Some(cursor_quad(index, image.size, position, size));
        }
        None
    }

    pub fn prepare_ui_draw(
        &self,
        textures: &mut Vec<TexturePixels>,
        ids: &mut HashMap<String, usize>,
        render: &mut RenderData,
        size: (u32, u32),
    ) -> Option<Draw> {
        let draw = self.prepare_source_draw(textures, ids, size)?;
        render.extend_texture_pixels(textures);
        Some(draw)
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
