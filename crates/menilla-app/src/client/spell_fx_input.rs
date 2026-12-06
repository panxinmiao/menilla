//! Read-only native spell visual facts from the unique session/DBC owners.
use super::{NativeSession, names::type_flags::DO_NOT_PLAY_WOUND_ANIM};
pub(crate) use super::combat_presentation::{KitStage, PresentationDebt};
use anyhow::{Context, Result};
use menilla_assets::spell_visual::SpellVisualDefinition;
impl NativeSession {
    pub(crate) fn spell_fx_weapon(&self, unit: u64) -> Option<u32> {
        let s = self.shared.borrow();
        super::combat_presentation::ranged_weapon_visual(
            &s.objects,
            unit,
            self.catalogs.item_displays.as_ref(),
            |id| s.casting_items.held(id),
        )
    }
    pub(crate) fn spell_fx_definition(
        &self,
        id: u32,
        weapon: Option<u32>,
    ) -> Result<SpellVisualDefinition> {
        let spells = self
            .catalogs
            .spells
            .as_ref()
            .context("source spell catalog absent")?;
        menilla_assets::spell_visual::resolve_borrowed(
            &spells.catalog,
            self.catalogs
                .spell_visuals
                .as_ref()
                .context("source spell visuals absent")?,
            &spells.radii,
            id,
            weapon,
        )
    }
    pub(crate) fn spell_fx_known(&self) -> Vec<u32> {
        self.shared
            .borrow()
            .action_state
            .book
            .spells
            .iter()
            .copied()
            .collect()
    }
}

impl super::ClientHost {
    pub(crate) fn spell_fx_environmental_kit(
        &self,
        owner: menilla_world::effects::client::Owner,
        kit_id: u32,
    ) {
        if self
            .catalogs
            .spell_visuals
            .as_ref()
            .and_then(|v| v.kit(kit_id))
            .is_none()
        {
            return;
        }
        self.shared
            .borrow_mut()
            .combat_presentation
            .queue_fx_notice(PresentationDebt::KitPush {
                unit: owner.guid,
                allocation: owner.allocation,
                kit_id,
                at: super::group::stamp(),
            });
    }
    pub(crate) fn spell_fx_release_entity(
        &self,
        owner: menilla_world::effects::client::Owner,
        entity: myth::prelude::NodeHandle,
    ) {
        self.shared
            .borrow_mut()
            .combat_presentation
            .queue_fx_notice(PresentationDebt::RenderEntityRelease {
                unit: owner.guid,
                allocation: owner.allocation,
                entity,
                at: super::group::stamp(),
            });
    }
    pub(crate) fn spell_fx_bind_entity(
        &self,
        owner: menilla_world::effects::client::Owner,
        entity: myth::prelude::NodeHandle,
    ) {
        self.shared
            .borrow_mut()
            .combat_presentation
            .queue_fx_notice(PresentationDebt::RenderEntityBind {
                unit: owner.guid,
                allocation: owner.allocation,
                entity,
            });
    }
}

impl NativeSession {
    pub(crate) fn spell_fx_stamp(&self) -> u64 {
        super::group::stamp()
    }
    pub(crate) fn spell_fx_no_wound_anim(&self, entry: Option<u32>) -> bool {
        entry
            .and_then(|entry| {
                self.shared
                    .borrow()
                    .names
                    .creature_record(entry)
                    .map(|r| r.type_flags & DO_NOT_PLAY_WOUND_ANIM != 0)
            })
            .unwrap_or(false)
    }
    pub(crate) fn spell_fx_consequence(
        &self,
        effect: &menilla_world::effects::client::Consequence,
    ) -> bool {
        use menilla_assets::spell_visual::AnimationIntent as I;
        use menilla_world::effects::client::Consequence as C;
        let (owner, intent) = match effect {
            C::Animation { owner, intent } | C::PriorAnimation { owner, intent } => {
                (*owner, *intent)
            }
            C::Wound(owner) => (*owner, I::Wound),
            C::Defense {
                owner,
                victim_state,
            } => (
                *owner,
                I::Play(match victim_state {
                    2 => 30,
                    5 => 24,
                    _ => return false,
                }),
            ),
            _ => return false,
        };
        let mut s = self.shared.borrow_mut();
        let super::SharedState {
            objects,
            combat_presentation,
            ..
        } = &mut *s;
        if matches!(effect, C::PriorAnimation { .. }) {
            combat_presentation.fx_prior_request(objects, owner.logical(), intent)
        } else {
            combat_presentation.fx_request(objects, owner.logical(), intent)
        }
    }
}

impl NativeSession {
    /// Source raw record integer, sampled by DynamicObject Initialize only.
    pub(crate) fn spell_fx_effect_level(&self) -> Option<i32> {
        self.shared
            .borrow()
            .cvars
            .get("spellEffectLevel")
            .map(benilla_ui::script::s_str_to_int)
    }
}
