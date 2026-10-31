// Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! Pinned aura_visual body nodes and spell_visual state-slot ordering.
//! No renderer, damage clock or inferred spell identity. See source_auras.provenance.json.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum AuraNode {
    Alpha(f32),
    Tint([u8; 3]),
    AnimRate(f32),
}

pub fn node_for(proc: benilla_formats::CharProc) -> Option<AuraNode> {
    match proc.ty {
        14 => Some(AuraNode::Alpha(proc.params[0])),
        1 => {
            let v = proc.params[0].round().clamp(0.0, 0xff_ffff as f32) as u32;
            Some(AuraNode::Tint([(v >> 16) as u8, (v >> 8) as u8, v as u8]))
        }
        11 => Some(AuraNode::AnimRate(proc.params[0])),
        _ => None,
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StateKit {
    pub anim_id: Option<u16>,
    pub nodes: [Option<AuraNode>; 4],
}
impl StateKit {
    /// Preserve the authored CharProc columns; holes do not reorder later nodes.
    pub fn from_definition(kit: &crate::spell_visual::KitDefinition) -> Self {
        Self {
            anim_id: kit.animation_id,
            nodes: kit.char_proc_slots.map(|proc| {
                proc.and_then(|proc| {
                    node_for(benilla_formats::CharProc {
                        ty: proc.ty,
                        params: proc.params,
                    })
                })
            }),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AuraNodes {
    alpha: Vec<(u32, f32)>,
    tint: Vec<(u32, [u8; 3])>,
    rate: Vec<(u32, f32)>,
    base: f32,
    current: f32,
    from: f32,
    to: f32,
    started: f32,
}
impl Default for AuraNodes {
    fn default() -> Self {
        Self::new(1.0)
    }
}
impl AuraNodes {
    pub fn new(base: f32) -> Self {
        Self {
            alpha: vec![],
            tint: vec![],
            rate: vec![],
            base,
            current: base,
            from: base,
            to: base,
            started: 0.0,
        }
    }
    fn target(&self) -> f32 {
        (self.base * self.alpha.first().map_or(1.0, |(_, f)| *f)).clamp(0.0, 1.0)
    }
    fn retarget(&mut self, now: f32) {
        let target = self.target();
        if (target - self.to).abs() <= f32::EPSILON {
            return;
        }
        self.from = self.current;
        self.to = target;
        self.started = now;
    }
    pub fn set_base(&mut self, base: f32, now: f32) {
        if (self.base - base).abs() > f32::EPSILON {
            self.base = base;
            self.retarget(now);
        }
    }
    pub fn tick(&mut self, now: f32) -> f32 {
        let t = (now - self.started).clamp(0.0, 1.0);
        self.current = self.from + (self.to - self.from) * t * t * t;
        self.current
    }
    pub fn alpha(&self) -> f32 {
        self.current
    }
    pub fn head_tint(&self) -> Option<[u8; 3]> {
        self.tint.first().map(|(_, rgb)| *rgb)
    }
    pub fn head_anim_rate(&self) -> Option<f32> {
        self.rate.first().map(|(_, r)| *r)
    }
    pub fn reap(&mut self, spell: u32, now: f32) {
        self.alpha.retain(|(s, _)| *s != spell);
        self.tint.retain(|(s, _)| *s != spell);
        self.rate.retain(|(s, _)| *s != spell);
        self.retarget(now);
    }
    pub fn install(&mut self, spell: u32, nodes: &[Option<AuraNode>; 4], now: f32) {
        self.alpha.retain(|(s, _)| *s != spell);
        self.tint.retain(|(s, _)| *s != spell);
        self.rate.retain(|(s, _)| *s != spell);
        for node in nodes.iter().flatten() {
            match *node {
                AuraNode::Alpha(v) => self.alpha.insert(0, (spell, v)),
                AuraNode::Tint(v) => self.tint.insert(0, (spell, v)),
                AuraNode::AnimRate(v) => self.rate.insert(0, (spell, v)),
            }
        }
        self.retarget(now);
    }
}

/// Source mesh_tag::alpha_bits (zero is a sentinel for opaque; visibility owns
/// the fully transparent cull). Called once after all declared alpha factors.
pub fn quantized_alpha(alpha: f32) -> f32 {
    let bits = if alpha <= 0.0 {
        1
    } else {
        (alpha.min(1.0) * 63.0).round().max(1.0) as u32
    };
    bits as f32 / 63.0
}

#[derive(Default, Debug)]
pub struct UnitAuras {
    pub nodes: AuraNodes,
    armed: Vec<u32>,
    pins: Vec<(u32, u16)>,
}
impl UnitAuras {
    /// Input is actual occupied slots in stable ascending order. Reap first,
    /// dedup the first occurrence, install at the head, preserve refresh clocks.
    /// Return the last add-edge recompute (including Stand=0), never an Emote.
    pub fn sync(&mut self, slots: &[(u32, StateKit)], base: f32, now: f32) -> Option<u16> {
        self.nodes.set_base(base, now);
        for &spell in &self.armed {
            if !slots.iter().any(|(s, _)| *s == spell) {
                self.nodes.reap(spell, now);
                self.pins.retain(|(s, _)| *s != spell);
            }
        }
        let mut next = Vec::with_capacity(slots.len());
        let mut recompute = None;
        for &(spell, kit) in slots {
            if next.contains(&spell) {
                continue;
            }
            next.push(spell);
            if self.armed.contains(&spell) {
                continue;
            }
            self.nodes.install(spell, &kit.nodes, now);
            if let Some(id) = kit.anim_id {
                recompute = Some(id);
                if id > 0 {
                    self.pins.insert(0, (spell, id));
                }
            }
        }
        self.armed = next;
        self.nodes.tick(now);
        recompute
    }
    pub fn pin(&self) -> Option<u16> {
        self.pins.first().map(|(_, id)| *id)
    }
}

#[cfg(test)]
#[path = "source_auras_tests.rs"]
mod tests;
