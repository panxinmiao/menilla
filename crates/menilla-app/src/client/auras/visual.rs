//! Source aura_visual pure body-node lists. Publication to actual actor
//! materials, kit attachments/sounds and animation clocks is a separate consumer.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
fn fade_alpha(from: f32, to: f32, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    from + (to - from) * t * t * t
}
/// The aura-alpha ramp, `StartAlphaFade(target, 1000 ms)` (`0x614f80`) eased `clamp01(t)³` by
/// [`fade_alpha`] (`0x614a90`). A code constant, not a kit column: the ghost kit's proc 14 carries
/// no `1000.0` yet ramps over the same second.
pub(crate) const AURA_ALPHA_FADE_SECS: f32 = 1.0;

/// Under half a step of the tag's 6-bit alpha field (1/64): a ramp this close has arrived.
const ALPHA_EPS: f32 = 1.0 / 128.0;

/// One CharProc node a kit installs on a unit, keyed by spell id as the reference keys `node+0x18`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum AuraNode {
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
pub(crate) struct AuraNodes {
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
    pub(crate) fn new(base: f32) -> Self {
        Self {
            base,
            current: base,
            from: base,
            to: base,
            ..Default::default()
        }
    }
    /// Source display-row refresh changes the target from the current ramp
    /// value; it does not replace live nodes or restart an unchanged target.
    pub(crate) fn refresh_base(&mut self, base: f32, now: f32) {
        self.base = base;
        self.retarget(now);
    }

    /// `0x60d180`: `baseAlpha` times the head alpha node's factor alone, never a product over the
    /// list; an empty list leaves `baseAlpha` (`0x60d195`).
    fn target(&self) -> f32 {
        let head = self.alpha.first().map_or(1.0, |(_, f)| *f);
        (self.base * head).clamp(0.0, 1.0)
    }

    /// Aim the ramp at the target from where it is now; an unmoved target leaves it alone, so an
    /// aura refresh does not restart the ease.
    fn retarget(&mut self, now: f32) {
        let target = self.target();
        if (target - self.to).abs() <= f32::EPSILON {
            return;
        }
        self.from = self.current;
        self.to = target;
        self.started = now;
    }

    pub(crate) fn tick(&mut self, now: f32) -> f32 {
        let t = (now - self.started) / AURA_ALPHA_FADE_SECS;
        self.current = fade_alpha(self.from, self.to, t);
        self.current
    }

    pub(crate) fn translucent(&self) -> bool {
        self.current < 1.0 - ALPHA_EPS
    }

    /// The head tint node's RGB, which the reference's per-frame apply reads (`0x60cbd9`).
    pub(crate) fn head_tint(&self) -> Option<[u8; 3]> {
        self.tint.first().map(|(_, rgb)| *rgb)
    }

    /// The head proc-11 node's rate, the one the unit's clocks run at.
    pub(crate) fn head_anim_rate(&self) -> Option<f32> {
        self.rate.first().map(|(_, r)| *r)
    }
}

pub(crate) fn node_for(proc: benilla_formats::CharProc) -> Option<AuraNode> {
    use benilla_formats::char_proc_type as ty;
    match proc.ty {
        ty::ALPHA => Some(AuraNode::Alpha(proc.params[0])),
        // A float holding an integral `0x00RRGGBB`, rounded (`0x60d8cc`): the ghost's 9222653.0
        // is 0x8CB9FD.
        ty::TINT => {
            let packed = proc.params[0].round().clamp(0.0, 0xff_ffff as f32) as u32;
            Some(AuraNode::Tint([
                (packed >> 16) as u8,
                (packed >> 8) as u8,
                packed as u8,
            ]))
        }
        // A playback rate, passed through: `0x60db7e` hands it to `SetBoneAnimSpeed` (`0x712910`)
        // unexamined.
        ty::ANIM_RATE => Some(AuraNode::AnimRate(proc.params[0])),
        _ => None,
    }
}

/// Drop every node one spell installed (`0x5ff290`) and re-aim the ramp.
pub(crate) fn reap(nodes: &mut AuraNodes, spell_id: u32, now: f32) {
    nodes.alpha.retain(|(spell, _)| *spell != spell_id);
    nodes.tint.retain(|(spell, _)| *spell != spell_id);
    nodes.rate.retain(|(spell, _)| *spell != spell_id);
    nodes.retarget(now);
}

/// Install one spell's nodes at the head of each list, replacing its prior set.
/// A second caster's copy uses the same spell key, as in the source driver.
pub(crate) fn install(nodes: &mut AuraNodes, spell_id: u32, procs: &[AuraNode], now: f32) {
    nodes.alpha.retain(|(spell, _)| *spell != spell_id);
    nodes.tint.retain(|(spell, _)| *spell != spell_id);
    nodes.rate.retain(|(spell, _)| *spell != spell_id);
    for proc in procs {
        match *proc {
            AuraNode::Alpha(value) => nodes.alpha.insert(0, (spell_id, value)),
            AuraNode::Tint(value) => nodes.tint.insert(0, (spell_id, value)),
            AuraNode::AnimRate(value) => nodes.rate.insert(0, (spell_id, value)),
        }
    }
    nodes.retarget(now);
}
