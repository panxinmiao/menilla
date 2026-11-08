//! Pinned loading_screen.rs 0x406a60 viewport and 0x7ffd34 bar descriptors.
//! Art is latched until dismissal; a destination snap never resolves new art.
use anyhow::Result;
use benilla_formats::{Chain, LoadingScreenCatalog, MapCatalog};
use benilla_ui::script::BlendMode;
use menilla_assets::ui::{Draw, FULL_UV, RenderData, TexturePixels};

pub(super) struct Cover {
    pub active: bool,
    pub presented: u32,
    pub ready_frames: u32,
    pub snapped: bool,
    pub displayed: f32,
    art: Option<usize>,
    border: Option<usize>,
    fill: Option<usize>,
    pub render: RenderData,
    textures: Vec<TexturePixels>,
    pointer_textures: std::collections::HashMap<String, usize>,
}

impl Cover {
    pub fn new(chain: &Chain) -> Self {
        let mut cover = Self {
            active: false,
            presented: 0,
            ready_frames: 0,
            snapped: false,
            displayed: 0.,
            art: None,
            border: None,
            fill: None,
            render: RenderData::default(),
            textures: vec![TexturePixels {
                wrap: false,
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
            }],
            pointer_textures: Default::default(),
        };
        cover.border = cover
            .texture(chain, r"Interface\Glues\LoadingBar\Loading-BarBorder.blp")
            .ok();
        cover.fill = cover
            .texture(chain, r"Interface\Glues\LoadingBar\Loading-BarFill.blp")
            .ok();
        cover
    }
    pub fn append_pointer(
        &mut self,
        pictures: &menilla_world::ui::cursor::stock::StockCursor,
        size: (u32, u32),
    ) {
        pictures.append_cover(
            &mut self.textures,
            &mut self.pointer_textures,
            &mut self.render,
            size,
        );
    }
    fn texture(&mut self, chain: &Chain, path: &str) -> Result<usize> {
        let decoded = benilla_blp::decode(&chain.read(path)?)?;
        let level = &decoded.mips[0];
        let index = self.textures.len();
        self.textures.push(TexturePixels {
            wrap: false,
            width: level.width,
            height: level.height,
            rgba: level.rgba.clone(),
        });
        Ok(index)
    }
    pub fn raise(
        &mut self,
        chain: &Chain,
        maps: &MapCatalog,
        screens: &LoadingScreenCatalog,
        map: Option<u32>,
    ) {
        if !self.active {
            self.art = map
                .and_then(|map| maps.loading_screen_id(map))
                .and_then(|id| screens.path(id))
                .and_then(|path| self.texture(chain, path).ok());
        }
        self.active = true;
        self.presented = 0;
        self.ready_frames = 0;
        self.snapped = false;
        self.displayed = 0.;
    }
    pub fn dismiss(&mut self) {
        self.active = false;
        self.art = None;
        self.presented = 0;
        self.ready_frames = 0;
    }
    pub fn prepare(&mut self, size: (u32, u32), widescreen: bool) {
        let (w, h) = (size.0 as f32, size.1 as f32);
        let a = if widescreen && w > 0. && h > 0. {
            0.75 * w / h
        } else {
            1.
        };
        let (aw, ah) = if a > 1. {
            (w / a, h)
        } else if a < 1. {
            (w, h * a)
        } else {
            (w, h)
        };
        let (x, y) = ((w - aw) * 0.5, (h - ah) * 0.5);
        let mut draws = vec![quad([0., 0., w, h], 0, size, false)];
        if let Some(art) = self.art {
            draws.push(quad([x, y, aw, ah], art, size, false));
        }
        if let Some(border) = self.border {
            draws.push(quad(
                [x + aw * 0.2, y + ah * 0.9, aw * 0.6, ah * 0.05],
                border,
                size,
                true,
            ));
            if let Some(fill) = self.fill.filter(|_| self.displayed > 0.) {
                draws.push(quad(
                    [
                        x + aw * 0.2375,
                        y + ah * 0.9125,
                        aw * 0.525 * self.displayed,
                        ah * 0.025,
                    ],
                    fill,
                    size,
                    true,
                ));
            }
        }
        self.render
            .publish_frame(&draws, &[], &self.textures, None, vec![]);
    }
}

fn quad([x, y, w, h]: [f32; 4], texture: usize, size: (u32, u32), blend: bool) -> Draw {
    Draw {
        corners: [[x, y], [x + w, y], [x + w, y + h], [x, y + h]],
        uv: FULL_UV,
        colors: [[1.; 4]; 4],
        texture,
        blend: if blend {
            BlendMode::Blend
        } else {
            BlendMode::Disable
        },
        circular: false,
        desaturated: false,
        clip: [0., 0., size.0 as f32, size.1 as f32],
        circle_rect: None,
    }
}
