//! Retained static-world GPU transport for pinned benilla 63167449.
//! Source admission/owner/PVS/pick lifetimes remain with the actual world.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_formats::{FogPolicy, ModelBlend, RenderSubmesh, WmoBatchClass};
use glam::{DVec3, Quat, Vec3};
use myth::resources::TextureHandle;
use std::{ops::Range, sync::Arc};

mod native_cell;
pub use native_cell::{NativeStaticCellMaterial,PublishedNativeCell,NativeCellMember,NativeCellMaterialKey,native_cell_material_key};
mod bake;
mod pass;
mod pool;
pub use bake::bake_region;
pub use pass::{FrameRegion, GxView, ResidentPrewarmStatus, StaticGxFrame, StaticGxPass};

/// Source cell size and dirty quiet/age windows. Region lifetimes are world-owned.
pub const CELL_SIZE: f32 = 533.333_3 / 4.;
pub const IDLE_FRAMES: u32 = 15;
pub const REBAKE_FRAMES: u32 = 120;
pub const MAX_DIRTY_FRAMES: u32 = 600;

pub const WORD_WRAP_X: u32 = 1 << 16;
pub const WORD_WRAP_Y: u32 = 1 << 17;
pub const WORD_UNLIT: u32 = 1 << 18;
pub const WORD_FOG_OFF: u32 = 1 << 19;
pub const WORD_SHADE_LIT: u32 = 1 << 20;
pub const WORD_TEXTURED: u32 = 1 << 21;
pub const WORD_WMO: u32 = 1 << 22;
pub const WORD_INTERIOR: u32 = 1 << 23;
pub const WORD_CLASS_INT: u32 = 1 << 24;
pub const WORD_CLASS_TRANS: u32 = 1 << 25;
pub const WORD_WINDOW: u32 = 1 << 26;
pub const WORD_HAS_VC: u32 = 1 << 27;
pub const WORD_MATTE: u32 = 1 << 28;
pub const RECORD_FOG_BIT: u32 = 1 << 14;
// Record w: exile 0, probe 1..=13, fog 14, current M2 ground shade 15..=22.
pub const RECORD_SHADE_SHIFT: u32 = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shade {
    Lit,
    Matte,
    Shaded,
    Rig,
}

/// These are the source spawn's BatchClass exclusions, supplied by its owner;
/// neither absence of a rig nor a constant material is an equivalent predicate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FormAdmission {
    pub animated: bool,
    pub sequence_owned: bool,
    pub shared_geometry: bool,
}
impl FormAdmission {
    pub fn admits(self, mesh: &RenderSubmesh, shade: Shade, wmo: bool) -> bool {
        !self.animated
            && !self.sequence_owned
            && !self.shared_geometry
            && mesh.billboard.is_none()
            && mesh.alpha_anim.is_none()
            && mesh.uv_anim.is_none()
            && mesh.rgb_anim.is_none()
            && mesh.stage1.is_none()
            && !mesh.env_map
            && !mesh.no_depth_write
            && !mesh.no_depth_test
            && !mesh.additive
            && matches!(mesh.blend, ModelBlend::Opaque | ModelBlend::AlphaTest)
            && (wmo || shade != Shade::Rig)
    }
}

/// Absolute source-render placement. Keep the translation in f64 until the
/// source bake recentres it; normals rotate only (source placements scale uniformly).
#[derive(Clone, Copy, Debug)]
pub struct PlacementTransform {
    pub translation: DVec3,
    pub rotation: Quat,
    pub scale: Vec3,
}
impl PlacementTransform {
    pub fn valid(self) -> bool {
        self.translation.is_finite()
            && self.rotation.is_finite()
            && (self.rotation.length_squared() - 1.).abs() < 0.001
            && self.scale.is_finite()
            && self.scale.x > 0.
            && (self.scale.x - self.scale.y).abs() < 1e-6
            && (self.scale.x - self.scale.z).abs() < 1e-6
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WmoFacts {
    pub interior: bool,
    pub class: Option<WmoBatchClass>,
    pub window: bool,
    pub order: u16,
    pub sidn: [u8; 3],
}

/// One source-qualified static batch. id is the caller's generational identity,
/// not a GUID or model path. No entity is destroyed when its draw is retained.
#[derive(Clone)]
pub struct Item {
    pub id: u64,
    pub geometry: Arc<RenderSubmesh>,
    pub transform: PlacementTransform,
    pub texture: Option<TextureHandle>,
    pub shade: Shade,
    pub wmo: Option<WmoFacts>,
    pub probe_slot: Option<u16>,
    /// WMO group or prop referrer-set ordinal. Never merge different selections.
    pub selection: Option<u16>,
    pub cutout: bool,
    pub two_sided: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub word: u32,
    pub anchor: [f32; 3],
    pub color: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct Draw {
    pub id: u64,
    pub index_range: Range<u32>,
    pub vertex_range: Range<u32>,
    pub texture: Option<TextureHandle>,
    pub cutout: bool,
    pub two_sided: bool,
    pub selection: Option<u16>,
    pub order: u16,
    pub sidn: [u8; 3],
    pub probe_slot: u16,
}

/// Immutable bake. A caller changes this Arc only when its source region rebakes.
pub struct Region {
    pub origin: Vec3,
    pub min: Vec3,
    pub max: Vec3,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    pub draws: Vec<Draw>,
}

/// Actual source verdict for one retained item this frame, in Region::draws order.
/// The existing world remains the sole visibility/fog/probe owner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemState {
    pub drawn: bool,
    pub interior_fog: bool,
    pub probe_slot: u16,
    /// Current ordinary M2 source_tag shade byte, independent of material Shade.
    /// WMO and interior-probe branches do not consume this byte.
    pub shade_byte: u8,
}

impl ItemState {
    pub(super) fn record_flags(self) -> u32 {
        u32::from(!self.drawn)
            | (u32::from(self.probe_slot) << 1)
            | u32::from(self.interior_fog) * RECORD_FOG_BIT
            | (u32::from(self.shade_byte) << RECORD_SHADE_SHIFT)
    }
}

impl Item {
    fn word(&self, index: u32) -> u32 {
        let sub = &self.geometry;
        index
            | u32::from(sub.wrap_x) * WORD_WRAP_X
            | u32::from(sub.wrap_y) * WORD_WRAP_Y
            | u32::from(sub.emissive) * WORD_UNLIT
            | u32::from(sub.fog_policy == FogPolicy::Off) * WORD_FOG_OFF
            | u32::from(self.wmo.is_none() && self.shade == Shade::Lit) * WORD_SHADE_LIT
            | u32::from(self.wmo.is_none() && self.shade == Shade::Matte) * WORD_MATTE
            | u32::from(self.texture.is_some()) * WORD_TEXTURED
            | u32::from(sub.vertex_colors.len() == sub.positions.len()) * WORD_HAS_VC
            | u32::from(self.wmo.is_none() && self.probe_slot.is_some()) * WORD_INTERIOR
            | self.wmo.map_or(0, |w| {
                WORD_WMO
                    | u32::from(w.interior) * WORD_INTERIOR
                    | u32::from(w.interior && w.class == Some(WmoBatchClass::Int)) * WORD_CLASS_INT
                    | u32::from(w.interior && w.class == Some(WmoBatchClass::Trans))
                        * WORD_CLASS_TRANS
                    | u32::from(w.window) * WORD_WINDOW
            })
    }
}
