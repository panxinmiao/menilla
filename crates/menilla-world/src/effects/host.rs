//! Source spell-FX owner lifecycle, same-slot identity and emitter frame seam.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{kernel, pose};
use benilla_formats::WORLD_EFFECT_TAG;
use myth::prelude::{Mat4, NodeHandle, Scene};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectHost<K> {
    pub parent: Option<K>,
    pub effect_id: u32,
    pub tag: u16,
}
impl<K> Default for EffectHost<K> {
    fn default() -> Self {
        Self {
            parent: None,
            effect_id: 0,
            tag: WORLD_EFFECT_TAG,
        }
    }
}
impl<K> EffectHost<K> {
    pub fn new(parent: Option<K>, effect_id: u32, tag: u16) -> Self {
        Self {
            parent,
            effect_id,
            tag,
        }
    }
    pub fn sample(&self, parent: Option<ParentFrame>) -> HostVerdict {
        if self.parent.is_none() {
            return HostVerdict {
                exists: true,
                alpha: 1.,
                visible: true,
            };
        }
        let Some(parent) = parent else {
            return HostVerdict {
                exists: false,
                alpha: 0.,
                visible: false,
            };
        };
        HostVerdict {
            exists: true,
            alpha: parent.alpha,
            visible: self.tag == WORLD_EFFECT_TAG || parent.visible,
        }
    }
}
impl<K: PartialEq> EffectHost<K> {
    /// AddEffect's same-owner record/tag slot walk; removal drains particles but skips Decay.
    /// Record zero identifies no source slot and must not collapse free/custom effects.
    pub fn replaces(&self, old: &Self, old_decaying: bool, old_retiring: bool) -> bool {
        self.parent.is_some()
            && self.parent == old.parent
            && self.effect_id != 0
            && self.effect_id == old.effect_id
            && self.tag == old.tag
            && self.tag != WORLD_EFFECT_TAG
            && !old_decaying
            && !old_retiring
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParentFrame {
    pub alpha: f32,
    pub visible: bool,
}
impl ParentFrame {
    /// Read the structural root chain only. A mesh's independently sampled body-room/PVS
    /// verdict cannot hide a separate FX owner which samples its own source room.
    pub fn from_scene(scene: &Scene, root: NodeHandle, alpha: f32) -> Option<Self> {
        let mut next = Some(root);
        let mut visible = true;
        for _ in 0..256 {
            let Some(node) = next else {
                return Some(Self { alpha, visible });
            };
            let node = scene.node(node)?;
            visible &= node.visible;
            next = node.parent();
        }
        None
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostVerdict {
    pub exists: bool,
    pub alpha: f32,
    pub visible: bool,
}

/// Existing effect palette is WoW model-local; preserve the same source basis and
/// absent-bone fallback when an orphan particle pool freezes at its final frame.
pub fn emitter_frames(model: &kernel::Model, palette: &[Mat4], placement: Mat4) -> Vec<Mat4> {
    model
        .emitters
        .iter()
        .map(|emitter| {
            placement
                * pose::basis()
                * palette
                    .get(usize::from(emitter.source.bone))
                    .copied()
                    .unwrap_or(Mat4::IDENTITY)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn same_record_slot_is_owner_scoped_and_excludes_world_decay_and_unidentified_records() {
        let new = EffectHost::new(Some(17u64), 25, 3);
        let old = new;
        assert!(new.replaces(&old, false, false));
        assert!(!new.replaces(&EffectHost::new(Some(18), 25, 3), false, false));
        assert!(!new.replaces(&EffectHost::new(Some(17), 26, 3), false, false));
        assert!(!new.replaces(&EffectHost::new(Some(17), 25, 4), false, false));
        assert!(!new.replaces(&old, true, false));
        assert!(!new.replaces(&old, false, true));
        let plant = EffectHost::new(Some(17), 25, WORLD_EFFECT_TAG);
        assert!(!plant.replaces(&plant, false, false));
        let anonymous = EffectHost::new(Some(17), 0, 3);
        assert!(!anonymous.replaces(&anonymous, false, false));
        let free = EffectHost::<u64>::new(None, 25, 3);
        assert!(!free.replaces(&free, false, false));
    }
    #[test]
    fn world_plant_inherits_alpha_and_owner_loss_but_not_parent_scene_visibility() {
        let mut scene = Scene::new();
        let ancestor = scene.create_node();
        let root = scene.create_node();
        scene.attach(root, ancestor);
        scene.edit_node(ancestor).set_visible(false);
        let parent = ParentFrame::from_scene(&scene, root, 0.25);
        let plant = EffectHost::new(Some(root), 1, WORLD_EFFECT_TAG);
        let attached = EffectHost::new(Some(root), 1, 3);
        assert_eq!(
            plant.sample(parent),
            HostVerdict {
                exists: true,
                alpha: 0.25,
                visible: true
            }
        );
        assert_eq!(
            attached.sample(parent),
            HostVerdict {
                exists: true,
                alpha: 0.25,
                visible: false
            }
        );
        scene.remove_node(root);
        assert_eq!(
            plant.sample(ParentFrame::from_scene(&scene, root, 0.25)),
            HostVerdict {
                exists: false,
                alpha: 0.,
                visible: false
            }
        );
        assert_eq!(
            EffectHost::<NodeHandle>::default().sample(None),
            HostVerdict {
                exists: true,
                alpha: 1.,
                visible: true
            }
        );
    }
}
