//! Pinned631 form-list registrar, separate from cast/cancel dispatch.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_formats::{SpellCatalog, SpellDisplay};
const ATTR_EX2_STANCE_BAR_EXCLUDE: u32 = 0x2;
const ATTR_EX2_STANCE_BAR_FORCE: u32 = 0x10;
pub(crate) fn on_stance_bar(d: &SpellDisplay) -> bool {
    d.attributes_ex2 & ATTR_EX2_STANCE_BAR_EXCLUDE == 0
        && (d.shapeshift_form.is_some() || d.attributes_ex2 & ATTR_EX2_STANCE_BAR_FORCE != 0)
}
/// The bar's order (`0x4b2bb0`): by `StanceBarOrder`, negative last, then spell id; a spell with
/// no record last of all.
fn bar_key(id: u32, catalog: &SpellCatalog) -> (i64, u32) {
    let order = match catalog.get(id) {
        Some(d) if d.stance_bar_order >= 0 => i64::from(d.stance_bar_order),
        _ => i64::MAX,
    };
    (order, id)
}

/// The registrar's form leg (`0x4b27f4`-`0x4b2904`) for `spell_id`, on the stored list `forms`
/// ([`crate::ui_action::PlayerActions::forms`]): a stance-bar spell (module doc) replacing
/// `replaces` takes its place where the list holds it, unsorted, and adds nothing where it does not
/// (`0x4b2849`-`0x4b2878`); any other is appended unless listed (`0x4b2893`) and the list sorted
/// (`0x4b28f7`). Whether the list moved, which signals `UPDATE_SHAPESHIFT_FORMS` (`0x4b2904`).
pub(crate) fn form_learned(
    forms: &mut Vec<u32>,
    spell_id: u32,
    replaces: Option<u32>,
    catalog: &SpellCatalog,
) -> bool {
    if !catalog.get(spell_id).is_some_and(on_stance_bar) {
        return false;
    }
    if let Some(old) = replaces {
        return match forms.iter().position(|&f| f == old) {
            Some(at) => {
                forms[at] = spell_id;
                true
            }
            None => false,
        };
    }
    if forms.contains(&spell_id) {
        return false;
    }
    forms.push(spell_id);
    forms.sort_by_key(|&id| bar_key(id, catalog));
    true
}

/// A learn's or an unlearn's form leg, kept to apply again ([`crate::ui_action::PlayerActions::form_edits`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FormEdit {
    Learned {
        spell_id: u32,
        replaces: Option<u32>,
    },
    Unlearned {
        spell_id: u32,
    },
}

impl FormEdit {
    /// The edit's leg on `forms`, signalling nothing.
    pub(crate) fn apply(self, forms: &mut Vec<u32>, catalog: &SpellCatalog) {
        match self {
            FormEdit::Learned { spell_id, replaces } => {
                form_learned(forms, spell_id, replaces, catalog);
            }
            FormEdit::Unlearned { spell_id } => {
                form_unlearned(forms, spell_id);
            }
        }
    }
}

/// The unlearn's form leg (`0x4b2dc2`-`0x4b2e4e`): the last copy of `spell_id` the list holds
/// leaves it, the rest closing up; whether it held one, which signals `UPDATE_SHAPESHIFT_FORMS`.
pub(crate) fn form_unlearned(forms: &mut Vec<u32>, spell_id: u32) -> bool {
    match forms.iter().rposition(|&f| f == spell_id) {
        Some(at) => {
            forms.remove(at);
            true
        }
        None => false,
    }
}
