//! Pure play_kit_ext decisions from benilla 03b99f4 sound/{kit,math}.rs.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Caller retains device, bus budgets, voice ownership and platform transport.
use super::variation::{choose_variation, draw31};
use benilla_formats::{sound_kit_flags, SoundKit};

#[derive(Clone, Copy)]
pub struct PlayRequest {
    pub position: Option<[f32; 3]>,
    pub listener: [f32; 3],
    pub force_loop: bool,
    pub dedupe_exempt: bool,
    pub volume_mult: f32,
}
impl Default for PlayRequest {
    fn default() -> Self {
        Self {
            position: None,
            listener: [0.; 3],
            force_loop: false,
            dedupe_exempt: false,
            volume_mult: 1.,
        }
    }
}
pub struct SelectedKit {
    pub path: String,
    flags: u32,
    volume: f32,
    min_distance: f32,
    cutoff: f32,
    request: PlayRequest,
}
pub struct KitPlayback {
    pub position: Option<[f32; 3]>,
    pub volume: f32,
    pub playback_rate: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    pub looped: bool,
}
/// Cull before selecting; selection depletes before the caller's open/bus gates.
pub fn select(
    kit: &SoundKit,
    pool: &mut Vec<u32>,
    rng: &mut u32,
    request: PlayRequest,
) -> Option<SelectedKit> {
    select_variant(kit, pool, rng, request, None)
}

/// The source's explicit variation path bypasses the depleting pool.
pub fn select_variant(
    kit: &SoundKit,
    pool: &mut Vec<u32>,
    rng: &mut u32,
    request: PlayRequest,
    variant: Option<usize>,
) -> Option<SelectedKit> {
    select_file_variation(kit, pool, rng, request, variant, None)
}

/// Select from a confirmed localized subset in authored order.
pub fn select_file_variation(
    kit: &SoundKit,
    pool: &mut Vec<u32>,
    rng: &mut u32,
    request: PlayRequest,
    variant: Option<usize>,
    eligible: Option<&[usize]>,
) -> Option<SelectedKit> {
    if request.position.is_some_and(|p| {
        kit.distance_cutoff > 0.
            && !(kit.distance_cutoff * kit.distance_cutoff
                > p.into_iter()
                    .zip(request.listener)
                    .map(|(a, b)| (a - b) * (a - b))
                    .sum::<f32>())
    }) {
        return None;
    }
    let count = eligible.map_or(kit.files.len(), <[usize]>::len);
    let file_index = |i| eligible.map_or(i, |choices| choices[i]);
    let weights: Vec<_> = (0..count)
        .map(|i| kit.files.get(file_index(i)).map(|(_, weight)| *weight))
        .collect::<Option<_>>()?;
    if weights.is_empty() {
        return None;
    }
    let index = match variant {
        Some(i) if i < weights.len() => i,
        Some(_) => return None,
        None => choose_variation(pool, &weights, rng),
    };
    Some(SelectedKit {
        path: kit.files[file_index(index)].0.clone(),
        flags: kit.flags,
        volume: kit.volume,
        min_distance: kit.min_distance,
        cutoff: kit.distance_cutoff,
        request,
    })
}
/// SStrHash's ASCII case and slash folding, across every live file channel.
pub fn same_file(a: &str, b: &str) -> bool {
    let fold = |c: u8| {
        if c == b'/' {
            b'\\'
        } else {
            c.to_ascii_uppercase()
        }
    };
    a.len() == b.len() && a.bytes().zip(b.bytes()).all(|(a, b)| fold(a) == fold(b))
}
impl SelectedKit {
    pub fn duplicate_blocked<'a>(&self, live: impl IntoIterator<Item = &'a str>) -> bool {
        !self.request.dedupe_exempt
            && self.flags & sound_kit_flags::NO_DUPLICATES != 0
            && live.into_iter().any(|p| same_file(p, &self.path))
    }
    /// Invoke after successful decode, matching the source variation draw order.
    pub fn playback(&self, sample_rate: u32, rng: &mut u32) -> KitPlayback {
        let volume = if self.flags & sound_kit_flags::VARY_VOLUME != 0 {
            f64::from(self.volume) + f64::from(draw31(rng) as i32 - 15) * 0.01
        } else {
            f64::from(self.volume)
        } * f64::from(self.request.volume_mult);
        let volume = if !(volume > 0.) {
            0.
        } else {
            volume.min(1.) as f32
        };
        let playback_rate = if self.flags & sound_kit_flags::VARY_PITCH != 0 {
            let hz = 22050i32.wrapping_mul((draw31(rng) as i32).wrapping_add(0x55)) / 100;
            hz as f32 / sample_rate as f32
        } else {
            1.
        };
        KitPlayback {
            position: self.request.position,
            volume,
            playback_rate,
            min_distance: self.min_distance,
            // The source's backend range is 100000; positive cutoff is the host cull radius.
            // Zero cutoff retains its supplied 3D point and disables only that cull.
            max_distance: if self.cutoff > self.min_distance {
                self.cutoff
            } else {
                100000f32.max(self.min_distance + 1.)
            },
            looped: self.request.force_loop || self.flags & sound_kit_flags::LOOPING != 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn kit() -> SoundKit {
        SoundKit {
            id: 1,
            sound_type: 1,
            name: String::new(),
            files: vec![("Sound\\A.wav".into(), 1)],
            volume: 0.8,
            flags: sound_kit_flags::NO_DUPLICATES | sound_kit_flags::VARY_PITCH,
            min_distance: 0.25,
            distance_cutoff: 10.,
            eax_def: 0,
        }
    }
    #[test]
    fn cutoff_refusal_does_not_deplete_and_pool_replacement_bypasses_file_gate() {
        let mut k = kit();
        k.files.push(("Sound\\B.wav".into(), 1));
        let (mut pool, mut rng) = (vec![], 42);
        assert!(select(
            &k,
            &mut pool,
            &mut rng,
            PlayRequest {
                position: Some([10., 0., 0.]),
                ..Default::default()
            }
        )
        .is_none());
        assert!(pool.is_empty());
        assert_eq!(rng, 42);
        let pick = select(&k, &mut pool, &mut rng, PlayRequest::default()).unwrap();
        let duplicate = pick.path.replace('\\', "/").to_lowercase();
        assert!(pick.duplicate_blocked([duplicate.as_str()]));
        let pick = select(
            &k,
            &mut pool,
            &mut rng,
            PlayRequest {
                dedupe_exempt: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!pick.duplicate_blocked([pick.path.as_str()]));
    }
    #[test]
    fn uncullable_position_and_high_rate_file_keep_source_playback_parameters() {
        let mut k = kit();
        k.distance_cutoff = 0.;
        let (mut pool, mut rng) = (vec![], 42);
        let selected = select(
            &k,
            &mut pool,
            &mut rng,
            PlayRequest {
                position: Some([50., 0., 0.]),
                ..Default::default()
            },
        )
        .unwrap();
        let p = selected.playback(96000, &mut rng);
        assert_eq!(p.position, Some([50., 0., 0.]));
        assert_eq!(p.min_distance, 0.25);
        assert!(p.playback_rate > 0. && p.playback_rate < 0.27);
        assert_eq!(p.max_distance, 100000.);
    }
}
