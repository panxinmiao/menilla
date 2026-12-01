//! Reusable Myth renderer and source text/model preparation for stock WoW UI.
//! The host supplies the VM, input, content snapshots and explicit font fallback.
pub use crate::DecodedTexture;
use benilla_ui::script::BlendMode;
pub mod gpu;
pub mod portraits;
pub use gpu::RenderData;
mod pose;
pub use crate::retained_texture::RetainedTextureView;
pub mod source_models;
pub mod source_text;
pub mod source_texture;
pub const COOLDOWN: &str = r"Interface\Cooldown\UI-Cooldown-Indicator.mdx";
pub const FULL_UV: [[f32; 2]; 4] = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
pub const CHARACTER_PREVIEW_TEXTURE: usize = usize::MAX;
pub const TARGET_PORTRAIT_TEXTURE: usize = usize::MAX - 1;
pub const PLAYER_PORTRAIT_TEXTURE: usize = usize::MAX - 2;
pub const MINIMAP_COMPOSITE_TEXTURE: usize = usize::MAX - 3;
pub const FONT_ATLAS_TEXTURE: usize = usize::MAX - 4;
pub const GLUE_SCENE_TEXTURE: usize = usize::MAX - 5;
pub const INSPECT_PREVIEW_TEXTURE: usize = usize::MAX - 6;
/// One retained target per visible dressing-room widget. Slots are reused when panes close.
pub const DRESSUP_TEXTURE_BASE: usize = usize::MAX / 2;

#[derive(Clone, Copy)]
pub enum ServicePreview {
    Stable,
    Tabard,
}

impl ServicePreview {
    pub const ALL: [Self; 2] = [Self::Stable, Self::Tabard];

    pub const fn texture(self) -> usize {
        usize::MAX - 7 - self as usize
    }

    pub fn for_frame(name: &str) -> Option<Self> {
        match name {
            "PetStableModel" => Some(Self::Stable),
            "TabardModel" => Some(Self::Tabard),
            _ => None,
        }
    }

    fn from_texture(texture: usize) -> Option<Self> {
        Self::ALL.into_iter().find(|pane| pane.texture() == texture)
    }
}
pub const MOVIE_TEXTURE_BASE: usize = usize::MAX - 2048;
pub const MOVIE_TEXTURE_LIMIT: usize = usize::MAX - 1536;
pub const GAMMA_SHADER: &str = include_str!("gamma.wgsl");
pub struct TexturePixels {
    pub wrap: bool,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}
#[derive(Clone)]
pub struct Draw {
    pub corners: [[f32; 2]; 4],
    pub uv: [[f32; 2]; 4],
    pub colors: [[f32; 4]; 4],
    pub texture: usize,
    pub blend: BlendMode,
    pub circular: bool,
    pub desaturated: bool,
    pub clip: [f32; 4],
    pub circle_rect: Option<[f32; 4]>,
}
