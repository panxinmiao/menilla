//! TextureCreate's two candidate opens for native AddOn artwork.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use std::{cell::RefCell, collections::HashMap};

use benilla_formats::{
    Chain, LooseFile, TGA_GATE_PREFIX, blp_to_rgba, makes_device_texture, tga_texture_size,
    tga_to_rgba,
};
use menilla_assets::addon_files::AddonFiles;

pub(super) fn stem(path: &str) -> String {
    let key = path.replace('/', "\\").to_ascii_lowercase();
    match key.len().checked_sub(4) {
        Some(dot) if key.as_bytes()[dot] == b'.' => key[..dot].to_owned(),
        _ => key,
    }
}

fn candidates(path: &str) -> [(String, bool); 2] {
    let stem = stem(path);
    let mut order = [
        (format!("{stem}.blp"), false),
        (format!("{stem}.tga"), true),
    ];
    if path.to_ascii_lowercase().ends_with(".tga") {
        order.swap(0, 1);
    }
    order
}

#[derive(Default)]
pub(super) struct Probe {
    // SetTexture may ask from OnUpdate, so cache TGA header gates for this VM.
    gates: RefCell<HashMap<String, bool>>,
}

impl Probe {
    pub(super) fn found(&self, chain: &Chain, addons: &AddonFiles, path: &str) -> bool {
        candidates(path).into_iter().any(|(candidate, tga)| {
            let loose = (!path.contains('/'))
                .then(|| addons.find(&candidate))
                .flatten();
            if !tga {
                return loose.is_some() || chain.contains(&candidate);
            }
            let key = loose.as_ref().map_or_else(
                || format!("archive:{candidate}"),
                |file| file.to_string_lossy().into_owned(),
            );
            if let Some(&answer) = self.gates.borrow().get(&key) {
                return answer;
            }
            let bytes = match loose {
                Some(file) => LooseFile::Plain(file).read_prefix(TGA_GATE_PREFIX),
                None => chain.read(&candidate).ok(),
            };
            let Some(bytes) = bytes else { return false };
            let answer = tga_texture_size(&bytes).is_some();
            self.gates.borrow_mut().insert(key, answer);
            answer
        })
    }
}

pub(super) fn pixels(
    chain: &Chain,
    addons: &AddonFiles,
    path: &str,
) -> Option<(u32, u32, Vec<u8>)> {
    candidates(path).into_iter().find_map(|(candidate, tga)| {
        let bytes = if path.contains('/') {
            chain.read(&candidate)
        } else {
            addons.read(chain, &candidate)
        }
        .ok()?;
        // TGA needs a valid header to own the candidate. Once admitted, a decode
        // failure becomes white. A BLP that opens and then fails becomes solid green.
        if tga {
            let (width, height) = tga_texture_size(&bytes)?;
            return Some(tga_to_rgba(&bytes).unwrap_or_else(|_| {
                (
                    width,
                    height,
                    vec![0xff; width as usize * height as usize * 4],
                )
            }));
        }
        Some(
            blp_to_rgba(&bytes)
                .ok()
                .filter(|(w, h, _)| makes_device_texture(*w, *h))
                .unwrap_or_else(|| (8, 8, [0, 0xff, 0, 0xff].repeat(64))),
        )
    })
}
