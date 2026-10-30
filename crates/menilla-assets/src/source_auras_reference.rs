// Verbatim pure functions extracted from pinned benilla 7a403d0 aura_visual.rs.
// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
const AURA_ALPHA_FADE_SECS: f32 = 1.0;
const ALPHA_EPS: f32 = 1.0 / 128.0;
fn fade_alpha(from: f32, to: f32, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    from + (to - from) * t * t * t
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum AuraNode {
    /// Proc 14: the alpha factor (`node+0x78`).
    Alpha(f32),
    /// Proc 1: the body tint, unpacked from the param's `0x00RRGGBB`.
    Tint([u8; 3]),
    /// Proc 11: the playback rate of the unit's own clocks, `0.0` for the whole freeze family.
    AnimRate(f32),
}

/// One unit's CharProc node lists (the reference's `unit+0xb50` alpha and `unit+0xce0` tint lists)
/// and its alpha ramp. On the net entity root: the reference keeps one per CGUnit, and every
/// attached model renders off its owner's.
#[derive(Debug, Default)]
pub(super) struct AuraNodes {
    /// Proc-14 `(spell id, factor)` nodes, newest first, as the reference links at the head.
    alpha: Vec<(u32, f32)>,
    /// Proc-1 `(spell id, rgb)` nodes, newest first.
    tint: Vec<(u32, [u8; 3])>,
    /// Proc-11 `(spell id, rate)` nodes, newest first; the head drives the unit's clocks.
    rate: Vec<(u32, f32)>,
    /// `baseAlpha`, the display row's `CreatureModelAlpha / 255` for every unit, players included
    /// (`0x60d2d0`); kept current by [`refresh_base_alpha`].
    base: f32,
    /// The ramp's live value, which the parts render at.
    current: f32,
    /// The ramp, `from` to `to` over [`AURA_ALPHA_FADE_SECS`] from `started` (elapsed seconds).
    from: f32,
    to: f32,
    started: f32,
    /// Whether [`apply_aura_alpha`] owns this unit's parts: while translucent, plus the one frame
    /// at opaque that writes the settled alpha and hands the material back to its light law.
    authoring: bool,
}

impl AuraNodes {
    pub(super) fn new(base: f32) -> Self {
        Self {
            base,
            current: base,
            from: base,
            to: base,
            ..Default::default()
        }
    }

    /// `0x60d180`: `baseAlpha` times the head alpha node's factor alone, never a product over the
    /// list; an empty list leaves `baseAlpha` (`0x60d195`).
    pub(super) fn target(&self) -> f32 {
        let head = self.alpha.first().map_or(1.0, |(_, f)| *f);
        (self.base * head).clamp(0.0, 1.0)
    }

    /// Aim the ramp at the target from where it is now; an unmoved target leaves it alone, so an
    /// aura refresh does not restart the ease.
    pub(super) fn retarget(&mut self, now: f32) {
        let target = self.target();
        if (target - self.to).abs() <= f32::EPSILON {
            return;
        }
        self.from = self.current;
        self.to = target;
        self.started = now;
    }

    pub(super) fn tick(&mut self, now: f32) -> f32 {
        let t = (now - self.started) / AURA_ALPHA_FADE_SECS;
        self.current = fade_alpha(self.from, self.to, t);
        self.current
    }

    pub(super) fn translucent(&self) -> bool {
        self.current < 1.0 - ALPHA_EPS
    }

    /// The head tint node's RGB, which the reference's per-frame apply reads (`0x60cbd9`).
    pub(super) fn head_tint(&self) -> Option<[u8; 3]> {
        self.tint.first().map(|(_, rgb)| *rgb)
    }

    /// The head proc-11 node's rate, the one the unit's clocks run at.
    pub(super) fn head_anim_rate(&self) -> Option<f32> {
        self.rate.first().map(|(_, r)| *r)
    }

    /// A node set holding one proc-11 node, as a freeze aura leaves it, without the slot watcher.
    #[cfg(test)]
    pub(super) fn with_rate_node_for_tests(spell_id: u32, rate: f32) -> Self {
        Self {
            rate: vec![(spell_id, rate)],
            ..Default::default()
        }
    }
}

pub(super) fn reap(n: &mut AuraNodes, spell_id: u32, now: f32) {
    n.alpha.retain(|(s, _)| *s != spell_id);
    n.tint.retain(|(s, _)| *s != spell_id);
    n.rate.retain(|(s, _)| *s != spell_id);
    n.retarget(now);
}

pub(super) fn install(n: &mut AuraNodes, spell_id: u32, procs: &[AuraNode], now: f32) {
    n.alpha.retain(|(s, _)| *s != spell_id);
    n.tint.retain(|(s, _)| *s != spell_id);
    n.rate.retain(|(s, _)| *s != spell_id);
    for node in procs {
        match *node {
            AuraNode::Alpha(f) => n.alpha.insert(0, (spell_id, f)),
            AuraNode::Tint(rgb) => n.tint.insert(0, (spell_id, rgb)),
            AuraNode::AnimRate(r) => n.rate.insert(0, (spell_id, r)),
        }
    }
    n.retarget(now);
}
