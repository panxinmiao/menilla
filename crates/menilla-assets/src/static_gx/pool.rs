//! Fixed-capacity shared texture arrays: source pool.rs policy, exact GPU inputs.
use myth::renderer::graph::core::{AssetTextureVersionKey, PrepareContext, TextureDesc};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug)]
pub(super) struct Slot {
    pub class: u16,
    pub layer: u16,
    pub copied: bool,
}
pub(super) struct Class {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    mips: u32,
    capacity: u32,
    members: u32,
}
#[derive(Default)]
pub(super) struct Pool {
    pub classes: Vec<Class>,
    assigned: HashMap<AssetTextureVersionKey, Slot>,
    white: Option<u16>,
    white_submitted: bool,
}

impl Pool {
    pub fn assign(
        &mut self,
        device: &wgpu::Device,
        key: AssetTextureVersionKey,
        desc: &TextureDesc,
        mips: u32,
    ) -> Option<Slot> {
        if let Some(&slot) = self.assigned.get(&key) {
            return Some(slot);
        }
        if desc.size.width == 0
            || desc.size.height == 0
            || desc.size.depth_or_array_layers != 1
            || desc.sample_count != 1
            || mips == 0
            || desc.format.is_depth_stencil_format()
            || !desc.usage.contains(wgpu::TextureUsages::COPY_SRC)
            || !matches!(
                desc.format,
                wgpu::TextureFormat::Rgba8Unorm
                    | wgpu::TextureFormat::Rgba8UnormSrgb
                    | wgpu::TextureFormat::Bgra8Unorm
                    | wgpu::TextureFormat::Bgra8UnormSrgb
                    | wgpu::TextureFormat::Bc1RgbaUnorm
                    | wgpu::TextureFormat::Bc1RgbaUnormSrgb
                    | wgpu::TextureFormat::Bc2RgbaUnorm
                    | wgpu::TextureFormat::Bc2RgbaUnormSrgb
                    | wgpu::TextureFormat::Bc3RgbaUnorm
                    | wgpu::TextureFormat::Bc3RgbaUnormSrgb
            )
        {
            return None;
        }
        let ci =
            self.class_with_room(device, desc.size.width, desc.size.height, desc.format, mips)?;
        let class = &mut self.classes[ci];
        let slot = Slot {
            class: u16::try_from(ci).ok()?,
            layer: u16::try_from(class.members).ok()?,
            copied: false,
        };
        class.members += 1;
        self.assigned.insert(key, slot);
        Some(slot)
    }
    pub fn white(&mut self, ctx: &mut PrepareContext<'_>) -> u16 {
        let ci = if let Some(ci) = self.white {
            ci
        } else {
            let format = wgpu::TextureFormat::Rgba8UnormSrgb;
            let ci = if let Some(ci) = self
                .classes
                .iter()
                .position(|c| (c.width, c.height, c.format, c.mips) == (1, 1, format, 1))
            {
                // Untextured items sample but discard this layer's value; an
                // existing source class is sufficient, as in the source pool.
                self.white_submitted = true;
                ci
            } else {
                let ci = self
                    .class_with_room(ctx.device, 1, 1, format, 1)
                    .expect("white source pool class");
                self.classes[ci].members = 1;
                ci
            };
            let ci = u16::try_from(ci).expect("source pool class count fits u16");
            self.white = Some(ci);
            ci
        };
        if !self.white_submitted {
            ctx.queue_writes.write_texture(
                self.classes[usize::from(ci)].texture.as_image_copy(),
                &[255, 255, 255, 255],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        }
        ci
    }
    pub fn submitted(&mut self, copied: &[AssetTextureVersionKey]) {
        self.white_submitted = self.white.is_some();
        for key in copied {
            if let Some(slot) = self.assigned.get_mut(key) {
                slot.copied = true;
            }
        }
    }
    pub fn layer_count(&self) -> usize {
        self.assigned.len()
    }
    /// Logical texel/block payload at allocated capacity; excludes driver tiling.
    pub fn payload_bytes(&self) -> u64 {
        self.classes
            .iter()
            .map(|c| {
                let (bw, bh) = c.format.block_dimensions();
                let block = u64::from(c.format.block_copy_size(None).unwrap_or(4));
                (0..c.mips)
                    .map(|m| {
                        u64::from((c.width >> m).max(1).div_ceil(bw))
                            * u64::from((c.height >> m).max(1).div_ceil(bh))
                            * block
                    })
                    .sum::<u64>()
                    * u64::from(c.capacity)
            })
            .sum()
    }
    fn class_with_room(
        &mut self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
        mips: u32,
    ) -> Option<usize> {
        let matches =
            |c: &&Class| (c.width, c.height, c.format, c.mips) == (width, height, format, mips);
        if let Some(ci) = self
            .classes
            .iter()
            .position(|c| matches(&c) && c.members < c.capacity)
        {
            return Some(ci);
        }
        let max_layers = device
            .limits()
            .max_texture_array_layers
            .min(u16::MAX as u32);
        let capacity = self
            .classes
            .iter()
            .filter(matches)
            .map(|c| c.capacity)
            .max()
            .map_or(8, |v| v.saturating_mul(4))
            .min(max_layers);
        if capacity == 0 || self.classes.len() >= u16::MAX as usize {
            return None;
        }
        let ci = self.classes.len();
        self.classes
            .push(make_class(device, width, height, format, mips, capacity));
        Some(ci)
    }
}

fn make_class(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    mips: u32,
    capacity: u32,
) -> Class {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("source static GX fixed-capacity texture array"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: capacity,
        },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    Class {
        texture,
        view,
        width,
        height,
        format,
        mips,
        capacity,
        members: 0,
    }
}
