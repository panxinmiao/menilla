//! Native FrameXML MovieFrame texture publication (pinned ui_script/movie.rs).
use benilla_ui::{
    script::{movie_bitmap, MovieBitmap, UiScript},
    widget::FrameHandle,
};
use menilla_assets::{
    retained_texture::{RetainedTexturePool, RetainedTextureView},
    ui::{gpu::UiPaintPublisher, MOVIE_TEXTURE_BASE, MOVIE_TEXTURE_LIMIT},
};
use myth::renderer::Renderer;
use std::collections::HashMap;

struct Image {
    run: u64,
    serial: Option<u64>,
    bitmap: MovieBitmap,
    slot: usize,
    output: RetainedTexturePool,
}

#[derive(Default)]
pub(super) struct Images {
    images: HashMap<FrameHandle, Image>,
    decoded: Vec<u8>,
    bitmap: Vec<u8>,
}

impl Images {
    pub(super) fn picture(&self, frame: FrameHandle) -> Option<(usize, MovieBitmap)> {
        self.images
            .get(&frame)
            .and_then(|image| image.serial.map(|_| (image.slot, image.bitmap)))
    }

    pub(super) fn sync(
        &mut self,
        script: &UiScript,
        paint: &mut UiPaintPublisher,
        renderer: &Renderer,
    ) {
        let pictures = script.movie_pictures();
        self.images.retain(|frame, image| {
            let live = pictures.iter().any(|picture| picture.frame == *frame);
            if !live {
                paint.set_view(image.slot, None);
            }
            live
        });
        let (Some(device), Some(queue)) = (renderer.device(), renderer.queue()) else {
            return;
        };
        for picture in pictures {
            let previous = self.images.get(&picture.frame);
            if previous.is_some_and(|image| {
                image.run == picture.id && image.serial == Some(picture.serial)
            }) {
                continue;
            }
            let Some(bitmap) = movie_bitmap(picture.width) else {
                continue;
            };
            if !script.write_movie_rgba(picture.frame, &mut self.decoded) {
                continue;
            }
            if !fill_bitmap(bitmap, &self.decoded, picture.height, &mut self.bitmap) {
                continue;
            }
            if previous.is_none_or(|image| image.bitmap != bitmap || image.run != picture.id) {
                let slot = previous.map(|image| image.slot).or_else(|| {
                    (MOVIE_TEXTURE_BASE..MOVIE_TEXTURE_LIMIT)
                        .find(|slot| !self.images.values().any(|image| image.slot == *slot))
                });
                let Some(slot) = slot else {
                    continue;
                };
                paint.set_view(slot, None);
                self.images.insert(
                    picture.frame,
                    Image {
                        run: picture.id,
                        serial: None,
                        bitmap,
                        slot,
                        output: RetainedTexturePool::default(),
                    },
                );
            }
            let image = self
                .images
                .get_mut(&picture.frame)
                .expect("movie picture is seated");
            let Some(target) = image.output.acquire(|| {
                RetainedTextureView::new(device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("WoW MovieFrame decoded picture"),
                    size: wgpu::Extent3d {
                        width: bitmap.width,
                        height: bitmap.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                }))
            }) else {
                continue;
            };
            let texture = image.output.target(target).texture();
            queue.write_texture(
                texture.as_image_copy(),
                &self.bitmap,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bitmap.width * 4),
                    rows_per_image: Some(bitmap.height),
                },
                texture.size(),
            );
            image.output.publish(target);
            image.serial = Some(picture.serial);
            paint.set_view(image.slot, image.output.current());
        }
    }
}

fn fill_bitmap(bitmap: MovieBitmap, picture: &[u8], rows: u32, output: &mut Vec<u8>) -> bool {
    let row_bytes = bitmap.width as usize * 4;
    let rows = rows.min(bitmap.height.saturating_sub(bitmap.picture_row)) as usize;
    let height = bitmap.height as usize;
    let top = (height - bitmap.picture_row as usize - rows) * row_bytes;
    let content = rows * row_bytes;
    let Some(picture) = picture.get(..content) else {
        return false;
    };
    output.resize(height * row_bytes, 0);
    let (padding_above, rest) = output.split_at_mut(top);
    let (visible, padding_below) = rest.split_at_mut(content);
    for pixel in padding_above
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .chain(padding_below.as_chunks_mut::<4>().0)
    {
        *pixel = [0, 0, 0, 255];
    }
    visible.copy_from_slice(picture);
    true
}
