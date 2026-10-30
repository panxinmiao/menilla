//! Source sound variation laws. The caller owns the independent presentation RNG.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
pub fn random_word(state: &mut u64) -> u32 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    (*state >> 16) as u32
}

pub fn draw31(state: &mut u64) -> u32 {
    ((u64::from(random_word(state)) * 31) >> 32) as u32
}

pub fn choose_variation(pool: &mut Vec<u32>, weights: &[u32], rng: &mut u64) -> usize {
    if pool.len() != weights.len() || pool.iter().all(|w| *w == 0) {
        *pool = weights.to_vec();
        if pool.iter().all(|w| *w == 0) {
            pool.fill(1);
        }
    }
    let total: u64 = pool.iter().map(|w| u64::from(*w)).sum();
    let mut selected = (u64::from(random_word(rng)) * total) >> 32;
    for (i, weight) in pool.iter_mut().enumerate() {
        if selected < u64::from(*weight) {
            *weight -= 1;
            return i;
        }
        selected -= u64::from(*weight);
    }
    0
}
