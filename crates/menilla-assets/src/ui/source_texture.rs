//! Source texture-cache helpers and pinned ui_script/extract::uv_clamp_window.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.

/// Resolve the source minimap mask through a host's ordinary texture cache.
/// `Null` hides the map; a missing/undecodable texture uses the source green default.
pub fn minimap_mask_texture<T>(
    art: Option<benilla_ui::widget::MinimapArt>,
    host: &mut T,
    texture: fn(&mut T, &str) -> Option<usize>,
    cache: fn(
        &mut T,
    ) -> (
        &mut Vec<super::TexturePixels>,
        &mut std::collections::HashMap<String, usize>,
    ),
) -> Option<usize> {
    use benilla_ui::widget::{MinimapArt, MINIMAP_DEFAULT_MASK};
    let path = match art {
        None => Some(MINIMAP_DEFAULT_MASK.to_owned()),
        Some(MinimapArt::File(path)) => Some(path),
        Some(MinimapArt::Null) => return None,
        Some(MinimapArt::Missing) => None,
    };
    if let Some(id) = path.and_then(|path| texture(host, &path)) {
        return Some(id);
    }
    let (textures, ids) = cache(host);
    if let Some(id) = ids.get("#missing-mask") {
        return Some(*id);
    }
    let id = textures.len();
    textures.push(super::TexturePixels {
        wrap: false,
        width: 1,
        height: 1,
        rgba: vec![0, 255, 0, 255],
    });
    ids.insert("#missing-mask".into(), id);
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
