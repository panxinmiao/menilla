//! Source texture-cache helpers and pinned ui_script/extract::uv_clamp_window.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

type TextureCache<T> = fn(
    &mut T,
) -> (
    &mut Vec<super::TexturePixels>,
    &mut std::collections::HashMap<String, usize>,
);

pub fn minimap_mask_texture<T>(
    art: Option<benilla_ui::widget::MinimapArt>,
    host: &mut T,
    texture: fn(&mut T, &str) -> Option<usize>,
    cache: TextureCache<T>,
) -> Option<usize> {
    minimap_art_texture(
        benilla_ui::widget::MinimapArtSlot::Mask,
        art,
        host,
        texture,
        cache,
    )
}

/// Resolve each source minimap texture through the host cache. An empty name clears its slot.
pub fn minimap_art_texture<T>(
    slot: benilla_ui::widget::MinimapArtSlot,
    art: Option<benilla_ui::widget::MinimapArt>,
    host: &mut T,
    texture: fn(&mut T, &str) -> Option<usize>,
    cache: TextureCache<T>,
) -> Option<usize> {
    use benilla_ui::widget::{MinimapArt, MinimapArtSlot, MINIMAP_DEFAULT_MASK};
    let path = match art {
        None => Some(
            match slot {
                MinimapArtSlot::Mask => MINIMAP_DEFAULT_MASK,
                MinimapArtSlot::Icons => r"Interface\Minimap\POIIcons",
                MinimapArtSlot::Blips => r"Interface\Minimap\ObjectIcons",
            }
            .to_owned(),
        ),
        Some(MinimapArt::File(path)) => Some(path),
        Some(MinimapArt::Null) => return None,
        Some(MinimapArt::Missing) => None,
    };
    if let Some(id) = path.and_then(|path| texture(host, &path)) {
        return Some(id);
    }
    let (textures, ids) = cache(host);
    if let Some(id) = ids.get("#missing-minimap-art") {
        return Some(*id);
    }
    let id = textures.len();
    textures.push(super::TexturePixels {
        wrap: false,
        width: 8,
        height: 8,
        rgba: [0, 255, 0, 255].repeat(64),
    });
    ids.insert("#missing-minimap-art".into(), id);
    Some(id)
}

pub fn uv_clamp_window(uv: &[[f32; 2]; 4], size: (u32, u32)) -> Option<[f32; 4]> {
    let mut out = [1.0, 1.0, 0.0, 0.0]; // both axes off: `min > max`
    let mut any = false;
    for (axis, texels) in [(0usize, size.0), (1usize, size.1)] {
        if texels < 2 {
            continue; // a 1-texel axis has no interior to inset toward
        }
        let (lo, hi) = uv.iter().fold((f32::MAX, f32::MIN), |(lo, hi), c| {
            (lo.min(c[axis]), hi.max(c[axis]))
        });
        // Outside the texture (tiling), or the whole of it (the sampler's clamp is the window).
        if lo < -0.001 || hi > 1.001 || (lo <= 0.001 && hi >= 0.999) {
            continue;
        }
        let half = 0.5 / texels as f32;
        // A crop under one texel wide pins both bounds to its centre.
        let (lo, hi) = match hi - lo > 2.0 * half {
            true => (lo + half, hi - half),
            false => {
                let mid = 0.5 * (lo + hi);
                (mid, mid)
            }
        };
        out[axis] = lo;
        out[axis + 2] = hi;
        any = true;
    }
    any.then_some(out)
}
