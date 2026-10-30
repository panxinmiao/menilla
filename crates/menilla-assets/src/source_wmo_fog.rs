//! Camera-room MFOG selection, directly ported from pinned benilla.
//!
//! Source: `crates/benilla-world/src/wmo_portal/fog.rs` at
//! `7a403d0506fc4958f9aedb1f358d8032e3720240` (SHA256
//! `598d725ea3a6abb0502aee264d30a6c7e916ecd9075d2953194f20a55e100c81`).
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//!
//! Only the Bevy resource wrapper is omitted; the target type is shared with
//! [`crate::model_lighting`]. The caller still owns actual-camera portal/PVS classification,
//! true-interior admission and world-to-WMO coordinates. This selector alone does not connect
//! production indoor fog. The consumer owns the four-second transition and far-clip staging.

use benilla_formats::WmoFog;

use crate::model_lighting::WmoFogTarget;

/// The fog target for a camera at `eye_local` (WMO model space, WoW axes) in a group with
/// `fog_indices`; `None` on the one-record bail.
///
/// Index order and duplicates are intentional: equal-distance candidates preserve the four
/// supplied slots' order, and repeated indices fold repeatedly. Colours stay in the authored
/// gamma convention; distances and the start scalar remain unclamped source values.
pub fn select_wmo_fog(
    fogs: &[WmoFog],
    fog_indices: [u8; 4],
    eye_local: [f32; 3],
) -> Option<WmoFogTarget> {
    // The one-record bail (`0x69de4b`): the room keeps the scene fog.
    if fogs.len() < 2 {
        return None;
    }
    // Candidates from the group's fog indices: radius-tested, `flags & 1` excluded, sorted so the
    // nearest blends last (the client folds its up-to-4-nearest array).
    let mut cands: Vec<(f32, &WmoFog)> = fog_indices
        .iter()
        .filter_map(|&i| fogs.get(i as usize))
        .filter(|rec| rec.flags & 1 == 0)
        .filter_map(|rec| {
            let d = dist(eye_local, rec.pos);
            (d <= rec.radius_outer).then_some((d, rec))
        })
        .collect();
    cands.sort_by(|a, b| b.0.total_cmp(&a.0)); // farthest first, nearest folds last
    let mut acc = triple(&fogs[0]); // seed: the WMO default fog
    for (d, rec) in cands {
        let span = rec.radius_outer - rec.radius_inner;
        let w = if span > 0.0 {
            (1.0 - (d - rec.radius_inner) / span).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let t = triple(rec);
        for (a, b) in acc.color.iter_mut().zip(t.color) {
            *a += (b - *a) * w;
        }
        acc.end += (t.end - acc.end) * w;
        acc.start_scalar += (t.start_scalar - acc.start_scalar) * w;
    }
    Some(acc)
}

fn triple(rec: &WmoFog) -> WmoFogTarget {
    WmoFogTarget {
        color: unpack_argb(rec.color),
        end: rec.fog_end,
        start_scalar: rec.fog_start_scalar,
    }
}

/// MFOG colour dword to RGB 0..1: B,G,R,A in memory (`CImVector`) reads as LE `0xAARRGGBB`.
fn unpack_argb(c: u32) -> [f32; 3] {
    [
        ((c >> 16) & 0xff) as f32 / 255.0,
        ((c >> 8) & 0xff) as f32 / 255.0,
        (c & 0xff) as f32 / 255.0,
    ]
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}
