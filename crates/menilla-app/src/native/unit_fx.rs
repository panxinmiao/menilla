//! Pinned level-field ding through the one ordinary native CEffect host.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::spell_fx::SpellFxBindings;
use crate::client::unit_fx_receipts::LevelReceipt;
use benilla_formats::SpellVisualCatalog;
use menilla_assets::spell_visual::{EffectBinding, KitDefinition, SpellVisualStage as Stage};
use menilla_world::effects::client::{Class, Command, Owner};

fn level_command(receipt: &LevelReceipt, visuals: Option<&SpellVisualCatalog>) -> Option<Command> {
    hardcoded_command(
        receipt.owner,
        receipt.at,
        visuals,
        "HARDCODED Unit Level Up",
    )
}

fn hardcoded_command(
    owner: Owner,
    at: u64,
    visuals: Option<&SpellVisualCatalog>,
    name: &'static str,
) -> Option<Command> {
    let (effect_id, path) = visuals?.hardcoded_effect(name)?;
    Some(Command::Kit {
        owner: owner.unbound(),
        spell: 0,
        persistent: false,
        class: Class::Hold,
        follow_root: false,
        at: Some(at),
        kit: KitDefinition {
            stage: Stage::Impact,
            id: 0,
            animation_id: None,
            sound: None,
            shake: None,
            effects: vec![EffectBinding {
                stage: Stage::Impact,
                attachment: 0x13,
                effect_id,
                path: path.to_owned(),
            }],
            char_proc_slots: [None; benilla_formats::KIT_CHAR_PROCS],
        },
    })
}

/// No mutable level owner or timer. The effect's actual clip expires it, and
/// its own $SND event supplies sound through the existing model-event reader.
pub(super) fn level_up(
    receipt: &LevelReceipt,
    visuals: Option<&SpellVisualCatalog>,
    fx: &mut SpellFxBindings,
) {
    if let Some(command) = level_command(receipt, visuals) {
        fx.queue(command);
    }
}

/// `0x4ca363` plays the named Meeting Stone row on the same 0x13 OneShot host.
pub(super) fn meeting_stone_join(
    owner: Owner,
    at: u64,
    visuals: Option<&SpellVisualCatalog>,
    fx: &mut SpellFxBindings,
) {
    if let Some(command) = hardcoded_command(owner, at, visuals, "HARDCODED Meeting Stone Join") {
        fx.queue(command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ding_resolves_the_named_record_without_inventing_spell_or_kit_side_effects() {
        let visuals = SpellVisualCatalog::from_tables(Default::default(), Default::default())
            .with_hardcoded("hardcoded unit level up", 321, "Spells\\AuthoredDing.mdx");
        let receipt = LevelReceipt {
            owner: Owner {
                guid: 7,
                allocation: 9,
            },
            at: 123,
        };
        let Some(Command::Kit {
            owner,
            spell,
            kit,
            persistent,
            class,
            follow_root,
            at,
        }) = level_command(&receipt, Some(&visuals))
        else {
            panic!("named hardcoded row");
        };
        assert_eq!(owner.logical(), receipt.owner);
        assert_eq!(
            (spell, persistent, class, follow_root, at),
            (0, false, Class::Hold, false, Some(123))
        );
        assert_eq!(kit.stage, Stage::Impact);
        assert_eq!(
            (kit.id, kit.animation_id, kit.sound, kit.shake),
            (0, None, None, None)
        );
        assert!(kit.char_proc_slots.iter().all(Option::is_none));
        assert_eq!(
            kit.effects,
            vec![EffectBinding {
                stage: Stage::Impact,
                attachment: 19,
                effect_id: 321,
                path: "Spells\\AuthoredDing.mdx".into()
            }]
        );
        assert!(level_command(&receipt, None).is_none());
        let absent = SpellVisualCatalog::from_tables(Default::default(), Default::default());
        assert!(level_command(&receipt, Some(&absent)).is_none());
    }
}
