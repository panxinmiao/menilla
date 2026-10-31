//! Fixed benilla sound/kit.rs variation pool and sound/math.rs draw transform.
//! Caller owns an independent presentation stream, unrelated to gameplay RNG.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
pub fn random_word(state: &mut u32) -> u32 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    *state
}

pub fn draw31(state: &mut u32) -> u32 {
    ((u64::from(random_word(state)) * 31) >> 32) as u32
}

/// Source 0x45bb70 / 0x45bd40. One file or all-zero weights consumes no draw;
/// exhausted weights refill, and degenerate all-zero data selects the first file.
pub fn choose_variation(pool: &mut Vec<u32>, weights: &[u32], rng: &mut u32) -> usize {
    if weights.len() == 1 {
        return 0;
    }
    if pool.len() != weights.len() {
        *pool = weights.to_vec();
    }
    let mut total: u32 = pool.iter().sum();
    if total == 0 {
        pool.copy_from_slice(weights);
        total = pool.iter().sum();
    }
    if total == 0 {
        return 0;
    }
    let selected = random_word(rng) % total;
    let mut accumulated = 0u32;
    for (index, weight) in pool.iter_mut().enumerate() {
        accumulated += *weight;
        if accumulated > selected {
            *weight -= 1;
            return index;
        }
    }
    pool.len().saturating_sub(1)
}
